#[allow(dead_code)]
mod check_page;
#[allow(dead_code)]
mod wait;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;
use owc::network::Membership;
use owc_control::{Client, DeleteViewRequest, SaveViewRequest, peer_dir};
use owc_store::{CaptureRecord, Segment, header, scan_capture_ranges, signed_capture};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::sleep;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap()
}

async fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(owc_bin())
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(args)
        .output()
        .await
        .unwrap()
}

async fn run_cli_stdin(args: &[&str], stdin_bytes: &[u8]) -> std::process::Output {
    let mut child = Command::new(owc_bin())
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_bytes)
        .await
        .unwrap();
    child.wait_with_output().await.unwrap()
}

async fn stop_peer(data: &Path) {
    let _ = run_cli(&["--data", data.to_str().unwrap(), "peer", "stop"]).await;
}

async fn wait_complete(peer: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(client) = Client::connect(peer).await
            && let Ok(status) = client.status().await
            && status.browser.as_ref().is_some_and(|b| b.complete())
        {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("peer browser did not become complete in time");
}

async fn wait_solo_import_done(data: &Path) {
    let peer = peer_dir(data);
    let staged = owc::solo_import::staged_dir(data);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if !staged.exists()
            && let Ok(client) = Client::connect(&peer).await
            && let Ok(status) = client.status().await
            && status.solo_import.is_none()
        {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("solo import did not finish in time");
}

async fn query_sql(peer: &Path, sql: &str) -> Vec<Vec<owc_control::Value>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let last_err = match Client::connect(peer).await {
            Ok(client) => {
                let mut rows = Vec::new();
                match client
                    .sql(sql.to_owned(), |batch| {
                        rows.extend(batch.rows);
                    })
                    .await
                {
                    Ok(_) => return rows,
                    Err(e) => e.to_string(),
                }
            }
            Err(e) => e.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "sql timed out ({sql}): {last_err}"
        );
        sleep(Duration::from_millis(100)).await;
    }
}

fn collect_warc_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_warc_files(&path, out);
        } else if path.to_string_lossy().ends_with(".warc.gz") {
            out.push(path);
        }
    }
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn solo_peer_refuses_networking_and_promotes_in_place() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();

    let created = run_cli(&["--data", data, "network", "create", "--solo", "--yes"]).await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let peer = peer_dir(dir.path());
    wait_complete(&peer).await;

    let status_out = run_cli(&["--data", data, "status", "--json"]).await;
    assert!(status_out.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["peer"]["solo"], true);
    let original_peer_id = status_json["peer"]["peerId"].as_str().unwrap().to_owned();
    let original_fleet_id = status_json["peer"]["fleetId"].as_str().unwrap().to_owned();
    let original_network_id = status_json["peer"]["networkId"]
        .as_str()
        .unwrap()
        .to_owned();

    let invite_cli = run_cli(&["--data", data, "network", "invite"]).await;
    assert!(!invite_cli.status.success());
    assert!(
        String::from_utf8_lossy(&invite_cli.stderr).contains("solo mode"),
        "{}",
        String::from_utf8_lossy(&invite_cli.stderr)
    );
    let invite_rpc = Client::connect(&peer).await.unwrap().invite().await;
    assert!(invite_rpc.is_err());
    let remove_rpc = Client::connect(&peer)
        .await
        .unwrap()
        .remove(original_peer_id.clone())
        .await;
    assert!(remove_rpc.is_err());

    let client = Client::connect(&peer).await.unwrap();
    client
        .save_view(SaveViewRequest {
            name: "solo_pages".into(),
            sql: "SELECT url FROM pages".into(),
            description: "Solo saved view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();

    stop_peer(dir.path()).await;
    let limits_path = peer.join("contribution.json");
    let mut limits_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&limits_path).unwrap()).unwrap();
    limits_json["cpu_millicores"] = serde_json::json!(250);
    limits_json["memory_bytes"] = serde_json::json!(512 * 1024 * 1024);
    fs::write(&limits_path, serde_json::to_vec(&limits_json).unwrap()).unwrap();
    {
        let (_, _, mut store) = Membership::open_store(&peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://promote.example/page").unwrap()).unwrap();
        let html = b"<html><body>Promoted capture</body></html>";
        let mut rec = CaptureRecord::new(
            "https://promote.example/page",
            1_700_000_010_000_000_000,
            "p1",
        );
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
    }
    assert!(
        run_cli(&["--data", data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&peer).await;

    let bad_protection = run_cli(&[
        "--data",
        data,
        "network",
        "create",
        "--name",
        "Nordic news",
        "--max-age-seconds",
        "120",
        "--yes",
    ])
    .await;
    assert!(!bad_protection.status.success());

    let promoted = run_cli(&[
        "--data",
        data,
        "network",
        "create",
        "--name",
        "Nordic news",
        "--yes",
    ])
    .await;
    assert!(
        promoted.status.success(),
        "{}",
        String::from_utf8_lossy(&promoted.stderr)
    );
    wait_complete(&peer).await;

    let after_limits: serde_json::Value =
        serde_json::from_slice(&fs::read(&limits_path).unwrap()).unwrap();
    assert_eq!(after_limits["cpu_millicores"], 250);
    assert_eq!(after_limits["memory_bytes"], 512 * 1024 * 1024);

    let promoted_rows = query_sql(
        &peer,
        "SELECT url FROM pages WHERE url = 'https://promote.example/page'",
    )
    .await;
    assert_eq!(promoted_rows.len(), 1, "{promoted_rows:?}");

    let after_out = run_cli(&["--data", data, "status", "--json"]).await;
    let after_json: serde_json::Value = serde_json::from_slice(&after_out.stdout).unwrap();
    assert_eq!(after_json["peer"]["solo"], false);
    assert_eq!(after_json["peer"]["name"], "Nordic news");
    assert_eq!(after_json["peer"]["peerId"], original_peer_id);
    assert_eq!(after_json["peer"]["fleetId"], original_fleet_id);
    assert_eq!(after_json["peer"]["networkId"], original_network_id);

    let views = Client::connect(&peer)
        .await
        .unwrap()
        .list_views()
        .await
        .unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].name, "solo_pages");

    let invite_after = run_cli(&["--data", data, "network", "invite"]).await;
    assert!(
        invite_after.status.success(),
        "{}",
        String::from_utf8_lossy(&invite_after.stderr)
    );
    assert!(
        String::from_utf8(invite_after.stdout)
            .unwrap()
            .trim()
            .starts_with("owc3")
    );

    stop_peer(dir.path()).await;
}

#[tokio::test]
async fn solo_join_imports_captures_redirects_gzip_and_views_through_ranking() {
    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    let host_created = run_cli(&[
        "--data",
        host_data,
        "network",
        "create",
        "--name",
        "Team Archive",
        "--yes",
    ])
    .await;
    assert!(
        host_created.status.success(),
        "{}",
        String::from_utf8_lossy(&host_created.stderr)
    );
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;

    let invite_out = run_cli(&["--data", host_data, "network", "invite"]).await;
    assert!(invite_out.status.success());
    let ticket = String::from_utf8(invite_out.stdout).unwrap();

    let solo_dir = short_dir();
    let solo_data = solo_dir.path().to_str().unwrap();
    let solo_created =
        run_cli(&["--data", solo_data, "network", "create", "--solo", "--yes"]).await;
    assert!(solo_created.status.success());
    let solo_peer = peer_dir(solo_dir.path());
    wait_complete(&solo_peer).await;

    Client::connect(&solo_peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "solo_titles".into(),
            sql:
                "SELECT p.url, d.text FROM pages p JOIN documents d ON d.capture_id = p.capture_id"
                    .into(),
            description: "Titles captured solo".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();

    stop_peer(solo_dir.path()).await;

    let redirect_ts = 1_700_000_000_000_000_000i64;
    let target_ts = 1_700_000_001_000_000_000i64;
    let binary_ts = 1_700_000_002_000_000_000i64;
    {
        let (_, _, mut store) = Membership::open_store(&solo_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://example.com/start").unwrap()).unwrap();

        let mut redir = CaptureRecord::new("https://example.com/start", redirect_ts, "c1");
        redir.http_status = Some(301);
        redir.redirect_url = Some("https://example.com/final".into());
        redir.response_headers = vec![header(b"location", b"https://example.com/final")];
        let redir_kept = store.record_response(&seg, redir, None, None).unwrap();

        let html = b"<html><head><title>Imported Gzip</title></head><body>Hello solo</body></html>";
        let gz = gzip_bytes(html);
        let mut page = CaptureRecord::new("https://example.com/final", target_ts, "c1");
        page.http_status = Some(200);
        page.follows = Some(redir_kept.capture_id.into());
        page.media_type = Some("text/html".into());
        page.format = Some("html".into());
        page.response_headers = vec![
            header(b"content-type", b"text/html"),
            header(b"content-encoding", b"gzip"),
        ];
        store
            .record_response(&seg, page, Some(&gz), Some(html))
            .unwrap();

        let bin = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let mut img = CaptureRecord::new("https://example.com/logo.png", binary_ts, "c1");
        img.http_status = Some(200);
        img.media_type = Some("image/png".into());
        img.response_headers = vec![header(b"content-type", b"image/png")];
        store.record_response(&seg, img, Some(bin), None).unwrap();
    }

    let review_out = run_cli_stdin(
        &["--data", solo_data, "join", "--stdin", "--review"],
        ticket.as_bytes(),
    )
    .await;
    assert!(
        review_out.status.success(),
        "{}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    let review_json: serde_json::Value = serde_json::from_slice(&review_out.stdout).unwrap();
    assert!(review_json["replaces"].is_null(), "{review_json}");
    assert!(!review_json["migratesSolo"].is_null(), "{review_json}");

    let joined = run_cli_stdin(
        &["--data", solo_data, "join", "--stdin", "--yes"],
        ticket.as_bytes(),
    )
    .await;
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    wait_complete(&solo_peer).await;
    wait_solo_import_done(solo_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut rows = Vec::new();
    while Instant::now() < deadline {
        rows = query_sql(
            &solo_peer,
            "SELECT url, CAST(observed_at AS BIGINT) AS ts, redirect_url, http_status FROM captures ORDER BY observed_at",
        )
        .await;
        if rows.len() >= 3 {
            break;
        }
        sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(rows.len(), 3, "expected 3 imported captures: {rows:?}");
    assert_eq!(
        rows[0][0],
        owc_control::Value::Text("https://example.com/start".into())
    );
    assert_eq!(rows[0][1], owc_control::Value::Integer(redirect_ts));
    assert_eq!(
        rows[0][2],
        owc_control::Value::Text("https://example.com/final".into())
    );
    assert_eq!(
        rows[1][0],
        owc_control::Value::Text("https://example.com/final".into())
    );
    assert_eq!(rows[1][1], owc_control::Value::Integer(target_ts));
    assert_eq!(rows[1][3], owc_control::Value::Integer(200));
    assert_eq!(
        rows[2][0],
        owc_control::Value::Text("https://example.com/logo.png".into())
    );
    assert_eq!(rows[2][1], owc_control::Value::Integer(binary_ts));

    let view_rows = query_sql(&solo_peer, "SELECT url, text FROM views.solo_titles").await;
    assert_eq!(view_rows.len(), 1, "{view_rows:?}");
    assert!(
        matches!(view_rows[0][1], owc_control::Value::Text(ref t) if t.contains("Hello solo")),
        "{view_rows:?}"
    );

    let host_deadline = Instant::now() + Duration::from_secs(20);
    let mut host_rows = Vec::new();
    while Instant::now() < host_deadline {
        host_rows = query_sql(
            &host_peer,
            "SELECT url FROM pages WHERE url = 'https://example.com/final'",
        )
        .await;
        if !host_rows.is_empty() {
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        host_rows.len(),
        1,
        "host peer did not see imported capture through ranking"
    );

    let joined_membership = Membership::load(&solo_peer).unwrap().0;
    let host_membership = Membership::load(&host_peer).unwrap().0;
    stop_peer(solo_dir.path()).await;
    stop_peer(host_dir.path()).await;

    let mut warcs = Vec::new();
    collect_warc_files(&solo_peer.join("archive"), &mut warcs);
    collect_warc_files(&host_peer.join("archive"), &mut warcs);
    let mut new_redir_id = None;
    let mut final_follows = None;
    let mut final_body = None;
    let mut final_peer = None;
    let mut final_fleet = None;
    let mut final_network = None;
    for path in warcs {
        let bytes = fs::read(&path).unwrap();
        let Ok(scanned) = scan_capture_ranges(&bytes) else {
            continue;
        };
        for entry in scanned {
            if entry.record.url == "https://example.com/start" {
                new_redir_id = Some(entry.capture_id);
            }
            if entry.record.url == "https://example.com/final" {
                let slice = &bytes[entry.range.start as usize..entry.range.end as usize];
                let verified = signed_capture(slice, entry.capture_id).unwrap();
                final_follows = verified.record().follows.map(|f| *f);
                final_body = Some(verified.body().to_vec());
                final_peer = Some(*verified.record().peer);
                final_fleet = Some(*verified.record().fleet_id);
                final_network = Some(*verified.record().network_id);
            }
        }
    }
    let expected_gz = gzip_bytes(
        b"<html><head><title>Imported Gzip</title></head><body>Hello solo</body></html>",
    );
    assert!(new_redir_id.is_some());
    assert_eq!(final_follows, new_redir_id);
    assert_eq!(final_body.as_deref(), Some(expected_gz.as_slice()));
    assert_eq!(final_peer, Some(*joined_membership.peer.as_bytes()));
    assert_eq!(final_fleet, Some(*joined_membership.fleet_id.as_bytes()));
    assert_eq!(final_network, Some(host_membership.network.network_id()));
}

#[tokio::test]
async fn crash_between_staging_renames_recovers_solo_peer_and_offline_fleet_views_keep_existing() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    let created = run_cli(&[
        "--data",
        data,
        "network",
        "create",
        "--solo",
        "--yes",
        "--no-start",
    ])
    .await;
    assert!(created.status.success());
    let peer = peer_dir(dir.path());
    let (before, _) = Membership::load(&peer).unwrap();
    let staged = owc::solo_import::staged_dir(dir.path());
    fs::rename(&peer, &staged).unwrap();
    fs::write(staged.join("solo-import.json"), b"{}").unwrap();
    let leftover_stage = dir.path().join(".owc-solo-stage-leftover");
    fs::create_dir_all(&leftover_stage).unwrap();
    fs::write(leftover_stage.join("fleet.key"), b"secret").unwrap();
    assert!(!peer.exists());

    let status_out = run_cli(&["--data", data, "status", "--json"]).await;
    assert!(status_out.status.success());
    assert!(!peer.exists());
    assert!(staged.exists());
    assert!(leftover_stage.exists());

    let started = run_cli(&["--data", data, "peer", "start"]).await;
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    wait_complete(&peer).await;
    assert!(peer.exists());
    assert!(!staged.exists());
    assert!(!leftover_stage.exists());
    assert!(!peer.join("solo-import.json").exists());
    let status_after_recovery = run_cli(&["--data", data, "status", "--json"]).await;
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_after_recovery.stdout).unwrap();
    assert_eq!(status_json["peer"]["peerId"], before.peer.to_string());
    assert_eq!(status_json["peer"]["solo"], true);

    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    let host_created = run_cli(&[
        "--data",
        host_data,
        "network",
        "create",
        "--name",
        "Fleet Net",
        "--yes",
    ])
    .await;
    assert!(host_created.status.success());
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;

    Client::connect(&host_peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "shared_name".into(),
            sql: "SELECT url FROM pages LIMIT 1".into(),
            description: "Existing fleet view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();
    Client::connect(&host_peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "deleted_shared".into(),
            sql: "SELECT url FROM pages LIMIT 2".into(),
            description: "Will be deleted".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();
    Client::connect(&host_peer)
        .await
        .unwrap()
        .delete_view(DeleteViewRequest {
            name: "deleted_shared".into(),
            cascade: false,
        })
        .await
        .unwrap();

    let fleet_invite_path = host_dir.path().join("fleet.invitation");
    let fleet_invite = run_cli(&[
        "--data",
        host_data,
        "fleet",
        "invite",
        fleet_invite_path.to_str().unwrap(),
    ])
    .await;
    assert!(fleet_invite.status.success());
    let fleet_ticket = fs::read(&fleet_invite_path).unwrap();

    stop_peer(host_dir.path()).await;

    Client::connect(&peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "shared_name".into(),
            sql: "SELECT url FROM pages LIMIT 99".into(),
            description: "Solo conflicting view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();
    Client::connect(&peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "deleted_shared".into(),
            sql: "SELECT url FROM pages LIMIT 42".into(),
            description: "Solo resurrecting deleted view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();
    Client::connect(&peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "unique_solo".into(),
            sql: "SELECT url FROM pages LIMIT 5".into(),
            description: "Unique solo view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
        })
        .await
        .unwrap();

    let joined = run_cli_stdin(&["--data", data, "join", "--stdin", "--yes"], &fleet_ticket).await;
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    wait_complete(&peer).await;
    wait_solo_import_done(dir.path()).await;

    assert!(
        run_cli(&["--data", host_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&host_peer).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let views = Client::connect(&peer)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap();
        let host_views = Client::connect(&host_peer)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap();
        let has_shared = views.iter().find(|v| v.name == "shared_name");
        let has_unique = views.iter().find(|v| v.name == "unique_solo");
        let has_deleted = views.iter().any(|v| v.name == "deleted_shared");
        let host_has_unique = host_views.iter().any(|v| v.name == "unique_solo");
        if let (Some(shared), Some(_)) = (has_shared, has_unique)
            && shared.description == "Existing fleet view"
            && !has_deleted
            && host_has_unique
        {
            assert_eq!(shared.sql, "SELECT url FROM pages LIMIT 1");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "views did not converge: joined={views:?} host={host_views:?}"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(dir.path()).await;
    stop_peer(host_dir.path()).await;
}

#[tokio::test]
async fn solo_replace_deletes_without_importing_and_corrupt_import_fails_visibly() {
    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "network",
            "create",
            "--name",
            "Replace Net",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;
    let ticket = run_cli(&["--data", host_data, "network", "invite"])
        .await
        .stdout;

    let solo_dir = short_dir();
    let solo_data = solo_dir.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "--data",
            solo_data,
            "network",
            "create",
            "--solo",
            "--yes",
            "--no-start",
        ])
        .await
        .status
        .success()
    );
    let solo_peer = peer_dir(solo_dir.path());
    {
        let (_, _, mut store) = Membership::open_store(&solo_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://dropme.example/a").unwrap()).unwrap();
        let html = b"<html><body>Drop me</body></html>";
        let mut rec =
            CaptureRecord::new("https://dropme.example/a", 1_700_000_020_000_000_000, "d1");
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
    }

    let replaced = run_cli_stdin(
        &["--data", solo_data, "join", "--stdin", "--yes", "--replace"],
        &ticket,
    )
    .await;
    assert!(
        replaced.status.success(),
        "{}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    wait_complete(&solo_peer).await;
    assert!(!owc::solo_import::staged_dir(solo_dir.path()).exists());
    let rows = query_sql(&solo_peer, "SELECT url FROM captures").await;
    assert!(rows.is_empty(), "expected no imported captures: {rows:?}");
    stop_peer(solo_dir.path()).await;

    let corrupt_dir = short_dir();
    let corrupt_data = corrupt_dir.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "--data",
            corrupt_data,
            "network",
            "create",
            "--solo",
            "--yes",
            "--no-start",
        ])
        .await
        .status
        .success()
    );
    let corrupt_peer = peer_dir(corrupt_dir.path());
    {
        let (_, _, mut store) = Membership::open_store(&corrupt_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://corrupt.example/a").unwrap()).unwrap();
        let html = b"<html><body>Keep staged</body></html>";
        let mut rec =
            CaptureRecord::new("https://corrupt.example/a", 1_700_000_030_000_000_000, "c2");
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
    }
    let staged_join = run_cli_stdin(
        &[
            "--data",
            corrupt_data,
            "join",
            "--stdin",
            "--yes",
            "--no-start",
        ],
        &ticket,
    )
    .await;
    assert!(
        staged_join.status.success(),
        "{}",
        String::from_utf8_lossy(&staged_join.stderr)
    );
    let staged = owc::solo_import::staged_dir(corrupt_dir.path());
    let mut staged_warcs = Vec::new();
    collect_warc_files(&staged.join("archive"), &mut staged_warcs);
    assert_eq!(staged_warcs.len(), 1);

    fs::write(staged.join("solo-follows.json"), b"not-json").unwrap();
    assert!(
        run_cli(&["--data", corrupt_data, "peer", "start"])
            .await
            .status
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = Client::connect(&corrupt_peer)
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        if status
            .solo_import
            .as_ref()
            .and_then(|s| s.error.as_deref())
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected visible corrupt follows error: {status:?}"
        );
        sleep(Duration::from_millis(100)).await;
    }
    assert!(staged_warcs[0].exists());
    stop_peer(corrupt_dir.path()).await;

    fs::remove_file(staged.join("solo-follows.json")).unwrap();
    fs::write(&staged_warcs[0], b"tampered-bytes").unwrap();
    assert!(
        run_cli(&["--data", corrupt_data, "peer", "start"])
            .await
            .status
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = Client::connect(&corrupt_peer)
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        if status
            .solo_import
            .as_ref()
            .and_then(|s| s.error.as_deref())
            .is_some_and(|e| e.contains("damaged solo archive chunk"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected damaged chunk error: {status:?}"
        );
        sleep(Duration::from_millis(100)).await;
    }
    assert!(staged_warcs[0].exists());

    stop_peer(corrupt_dir.path()).await;
    stop_peer(host_dir.path()).await;
}
