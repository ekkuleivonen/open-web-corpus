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
use owc_control::{Client, SaveViewRequest, peer_dir};
use owc_store::{CaptureRecord, Segment, header, scan_capture_ranges, signed_capture};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::sleep;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn short_dir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        tempfile::Builder::new()
            .prefix("owc")
            .tempdir_in("/tmp")
            .unwrap()
    }
    #[cfg(not(unix))]
    {
        tempfile::Builder::new().prefix("owc").tempdir().unwrap()
    }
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

async fn wait_moved(data: &Path) {
    let peer = peer_dir(data);
    let staged = owc::moving::staged_dir(data);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if !staged.exists()
            && let Ok(client) = Client::connect(&peer).await
            && let Ok(status) = client.status().await
            && status.moving.is_none()
        {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("moving pages did not finish in time");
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
    let invite_rpc = Client::connect(&peer).await.unwrap().invite(None).await;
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
    let rendered_ts = 1_700_000_003_000_000_000i64;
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

        let dom = b"<html><head><title>Terms \x01 of use</title></head><body></body></html>";
        let mut rendered = CaptureRecord::new("https://example.com/rendered", rendered_ts, "c1");
        rendered.http_status = Some(200);
        rendered.media_type = Some("text/html".into());
        rendered.format = Some("html".into());
        rendered.fetch_method = "browser".into();
        rendered.fetch_browser = Some("HeadlessChrome/159.0".into());
        store
            .record_response(&seg, rendered, Some(dom), Some(dom))
            .unwrap();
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
    assert!(!review_json["moves"].is_null(), "{review_json}");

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
    wait_moved(solo_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut rows = Vec::new();
    while Instant::now() < deadline {
        rows = query_sql(
            &solo_peer,
            "SELECT url, CAST(observed_at AS BIGINT) AS ts, redirect_url, http_status FROM captures ORDER BY observed_at",
        )
        .await;
        if rows.len() >= 4 {
            break;
        }
        sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(rows.len(), 4, "expected 4 imported captures: {rows:?}");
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
    assert_eq!(rows[3][1], owc_control::Value::Integer(rendered_ts));

    let view_rows = query_sql(
        &solo_peer,
        "SELECT url, text FROM views.solo_titles ORDER BY url",
    )
    .await;
    assert_eq!(view_rows.len(), 2, "{view_rows:?}");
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
    let moved_network = Some(host_membership.network.network_id());
    let mut moved_image_bodies = Vec::new();
    let mut new_redir_id = None;
    let mut final_follows = None;
    let mut final_body = None;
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
            if entry.record.url == "https://example.com/logo.png"
                && Some(*entry.record.network_id) == moved_network
            {
                moved_image_bodies.push(entry.record.body_sha256.is_some());
            }
            if entry.record.url == "https://example.com/final" {
                let slice = &bytes[entry.range.start as usize..entry.range.end as usize];
                let verified = signed_capture(slice, entry.capture_id).unwrap();
                final_follows = verified.record().follows.map(|f| *f);
                final_body = Some(verified.body().to_vec());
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
    assert_eq!(final_fleet, Some(*joined_membership.fleet_id.as_bytes()));
    assert_eq!(final_network, moved_network);
    assert!(!moved_image_bodies.is_empty());
    assert!(moved_image_bodies.iter().all(|kept| !kept));
}

#[tokio::test]
async fn crash_between_staging_renames_recovers_solo_peer_and_move_keeps_local_views() {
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
    let staged = owc::moving::staged_dir(dir.path());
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
            description: "Host view".into(),
            column_descriptions: BTreeMap::new(),
            create_only: false,
            dry_run: false,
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

    Client::connect(&peer)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "shared_name".into(),
            sql: "SELECT url FROM pages LIMIT 99".into(),
            description: "Local moved view".into(),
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
    wait_moved(dir.path()).await;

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
    let local_shared = views.iter().find(|v| v.name == "shared_name").unwrap();
    assert_eq!(local_shared.description, "Local moved view");
    assert_eq!(local_shared.sql, "SELECT url FROM pages LIMIT 99");
    assert!(views.iter().any(|v| v.name == "unique_solo"));
    assert_eq!(host_views.len(), 1);
    assert_eq!(host_views[0].name, "shared_name");
    assert_eq!(host_views[0].description, "Host view");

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

    let kept = run_cli(&["--data", solo_data, "peer", "delete", "--yes"]).await;
    let message = String::from_utf8_lossy(&kept.stderr);
    assert!(
        !kept.status.success()
            && message.contains("only copies")
            && message.contains("dropme.example"),
        "{message}"
    );
    let replaced = run_cli_stdin(
        &[
            "--data",
            solo_data,
            "join",
            "--stdin",
            "--yes",
            "--replace",
            "--discard",
        ],
        &ticket,
    )
    .await;
    assert!(
        replaced.status.success(),
        "{}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    wait_complete(&solo_peer).await;
    assert!(!owc::moving::staged_dir(solo_dir.path()).exists());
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
    let staged = owc::moving::staged_dir(corrupt_dir.path());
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
            .moving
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
            .moving
            .as_ref()
            .and_then(|s| s.error.as_deref())
            .is_some_and(|e| e.contains("damaged old archive chunk"))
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

async fn succeed(args: &[&str], stdin: &[u8]) -> Vec<u8> {
    let out = run_cli_stdin(args, stdin).await;
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

async fn fleet_invitation(data: &Path) -> Vec<u8> {
    let folder = short_dir();
    let file = folder.path().join("fleet.invitation");
    let data = data.to_str().unwrap();
    succeed(
        &["--data", data, "fleet", "invite", file.to_str().unwrap()],
        b"",
    )
    .await;
    fs::read(file).unwrap()
}

fn record_page(peer: &Path, url: &str, observed_at: i64) {
    let site = Segment::of(&url::Url::parse(url).unwrap()).unwrap().site;
    record_in(peer, &site, url, observed_at);
}

fn record_in(peer: &Path, key: &str, url: &str, observed_at: i64) {
    let (_, _, mut store) = Membership::open_store(peer).unwrap();
    let html = format!("<html><body>{url}</body></html>");
    let mut page = CaptureRecord::new(url, observed_at, "c1");
    page.http_status = Some(200);
    page.media_type = Some("text/html".into());
    page.format = Some("html".into());
    page.response_headers = vec![header(b"content-type", b"text/html")];
    store
        .record_response(
            &Segment::from_key(key),
            page,
            Some(html.as_bytes()),
            Some(html.as_bytes()),
        )
        .unwrap();
}

fn held_captures(peer: &Path) -> usize {
    owc::moving::seal_store(peer).unwrap();
    let mut files = Vec::new();
    collect_warc_files(&peer.join("archive"), &mut files);
    files
        .iter()
        .flat_map(|file| scan_capture_ranges(&fs::read(file).unwrap()).unwrap())
        .map(|entry| entry.capture_id)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

async fn wait_rows(peer: &Path, sql: &str, expected: usize) -> Vec<Vec<owc_control::Value>> {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let rows = query_sql(peer, sql).await;
        if rows.len() == expected {
            return rows;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected} rows: {rows:?}"
        );
        sleep(Duration::from_millis(200)).await;
    }
}

async fn start_network(data: &Path, name: &str) {
    let data_text = data.to_str().unwrap();
    succeed(
        &[
            "--data", data_text, "network", "create", "--name", name, "--yes",
        ],
        b"",
    )
    .await;
    wait_complete(&peer_dir(data)).await;
}

async fn join(data: &Path, invitation: &[u8]) {
    let data_text = data.to_str().unwrap();
    succeed(
        &["--data", data_text, "join", "--stdin", "--yes"],
        invitation,
    )
    .await;
    wait_complete(&peer_dir(data)).await;
    wait_moved(data).await;
}

async fn share_a_page_each(pair: [&Path; 2]) {
    for data in pair {
        stop_peer(data).await;
    }
    record_page(&peer_dir(pair[0]), "https://example.com/one", 1);
    let second = &peer_dir(pair[1]);
    record_in(second, "example.com/1", "https://example.com/two", 2);
    for seconds in [3, 6, 12, 24, 48] {
        for data in pair {
            succeed(&["--data", data.to_str().unwrap(), "peer", "start"], b"").await;
        }
        for data in pair {
            wait_complete(&peer_dir(data)).await;
        }
        sleep(Duration::from_secs(seconds)).await;
        for data in pair {
            stop_peer(data).await;
        }
        if pair.map(|data| held_captures(&peer_dir(data))) == [2, 2] {
            break;
        }
    }
    for data in pair {
        succeed(&["--data", data.to_str().unwrap(), "peer", "start"], b"").await;
        wait_complete(&peer_dir(data)).await;
    }
}

const URLS: &str = "SELECT url FROM captures ORDER BY observed_at";

fn page(path: &str) -> Vec<owc_control::Value> {
    vec![owc_control::Value::Text(format!(
        "https://example.com/{path}"
    ))]
}

#[tokio::test]
async fn pages_held_by_two_moving_computers_arrive_once() {
    let dirs: [tempfile::TempDir; 3] = std::array::from_fn(|_| short_dir());
    let [home, first, second] = dirs.each_ref().map(|dir| dir.path());
    start_network(home, "Home").await;
    start_network(first, "Old").await;
    join(second, &fleet_invitation(first).await).await;
    share_a_page_each([first, second]).await;

    let invitation = fleet_invitation(home).await;
    join(first, &invitation).await;
    join(second, &invitation).await;
    let rows = wait_rows(&peer_dir(home), URLS, 2).await;
    assert_eq!(rows, [page("one"), page("two")]);
    for data in [home, first, second] {
        stop_peer(data).await;
    }
}

#[tokio::test]
async fn pages_moved_while_the_other_computer_is_off_are_all_kept_when_they_meet() {
    let dirs: [tempfile::TempDir; 2] = std::array::from_fn(|_| short_dir());
    let [home, moving] = dirs.each_ref().map(|dir| dir.path());
    start_network(home, "Home").await;
    start_network(moving, "Old").await;
    let invitation = fleet_invitation(home).await;
    for data in [home, moving] {
        stop_peer(data).await;
    }
    record_page(&peer_dir(home), "https://example.com/one", 1);
    record_page(&peer_dir(moving), "https://example.com/two", 2);
    record_page(&peer_dir(moving), "https://example.com/three", 3);
    let start = async |data: &Path| {
        succeed(&["--data", data.to_str().unwrap(), "peer", "start"], b"").await;
        wait_complete(&peer_dir(data)).await;
    };
    start(moving).await;
    join(moving, &invitation).await;
    stop_peer(moving).await;
    start(home).await;
    start(moving).await;
    for data in [home, moving] {
        let rows = wait_rows(&peer_dir(data), URLS, 3).await;
        assert_eq!(rows, [page("one"), page("two"), page("three")]);
    }
    for data in [home, moving] {
        stop_peer(data).await;
    }
    for data in [home, moving] {
        assert_eq!(held_captures(&peer_dir(data)), 3);
    }
}

#[tokio::test]
async fn a_copy_that_is_still_being_written_moves_too() {
    let dirs: [tempfile::TempDir; 3] = std::array::from_fn(|_| short_dir());
    let [home, writer, follower] = dirs.each_ref().map(|dir| dir.path());
    start_network(home, "Home").await;
    start_network(writer, "Old").await;
    join(follower, &fleet_invitation(writer).await).await;
    stop_peer(writer).await;
    record_page(&peer_dir(writer), "https://example.com/one", 1);
    succeed(&["--data", writer.to_str().unwrap(), "peer", "start"], b"").await;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let mut copies = Vec::new();
        collect_warc_files(&peer_dir(follower).join("archive"), &mut copies);
        if copies
            .iter()
            .any(|copy| fs::metadata(copy).is_ok_and(|file| file.len() > 0))
        {
            break;
        }
        assert!(Instant::now() < deadline, "no copy arrived");
        sleep(Duration::from_millis(200)).await;
    }

    join(follower, &fleet_invitation(home).await).await;
    let rows = wait_rows(&peer_dir(home), URLS, 1).await;
    assert_eq!(rows, [page("one")]);
    for data in [home, writer, follower] {
        stop_peer(data).await;
    }
}

#[tokio::test]
async fn pages_other_people_fetched_stay_in_the_network_you_leave() {
    let dirs: [tempfile::TempDir; 3] = std::array::from_fn(|_| short_dir());
    let [home, mine, stranger] = dirs.each_ref().map(|dir| dir.path());
    start_network(home, "Home").await;
    start_network(mine, "Shared").await;
    let public = succeed(
        &["--data", mine.to_str().unwrap(), "network", "invite"],
        b"",
    )
    .await;
    join(stranger, &public).await;
    share_a_page_each([mine, stranger]).await;

    join(mine, &fleet_invitation(home).await).await;
    let rows = wait_rows(&peer_dir(home), URLS, 1).await;
    assert_eq!(rows, [page("one")]);
    let rows = wait_rows(&peer_dir(stranger), URLS, 2).await;
    assert_eq!(rows, [page("one"), page("two")]);
    for data in [home, mine, stranger] {
        stop_peer(data).await;
    }
}

#[cfg(unix)]
fn ssh_computer(there: &Path) -> std::path::PathBuf {
    let bin = there.join(".local/bin");
    let data = there.join(".local/share/owc");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(owc_bin(), bin.join("owc")).unwrap();
    let ssh = there.join("ssh");
    fs::write(
        &ssh,
        format!(
            "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nHOME={} exec sh -c \"$3\"\n",
            there.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    data
}

#[cfg(unix)]
#[tokio::test]
async fn discarding_over_ssh_when_start_fails_requires_the_same_readable_peer() {
    let dirs: [tempfile::TempDir; 2] = std::array::from_fn(|_| short_dir());
    let [home, there] = dirs.each_ref().map(|dir| dir.path());
    let data = ssh_computer(there);
    start_network(home, "Home").await;
    join(&data, &fleet_invitation(home).await).await;
    stop_peer(&data).await;
    let folder = peer_dir(&data);
    let id = Membership::load(&folder).unwrap().0.peer.to_string();
    record_page(&folder, "https://example.com/only", 1);
    let log = owc_control::prepare_run_dir(&folder)
        .unwrap()
        .join("peer.log");
    fs::remove_file(&log).unwrap();
    fs::create_dir(log).unwrap();
    let remove = async |discard: bool| {
        let mut command = Command::new(owc_bin());
        command
            .env("PATH", format!("{}:/usr/bin:/bin", there.display()))
            .args([
                "--data",
                home.to_str().unwrap(),
                "fleet",
                "remove",
                &id,
                "--over",
                "studio",
                "--steps",
            ]);
        if discard {
            command.arg("--discard");
        }
        command.output().await.unwrap()
    };
    let refused = remove(false).await;
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("could not start") && message.contains("--discard"),
        "{message}"
    );
    let key = folder.join("peer.key");
    fs::rename(&key, there.join("saved")).unwrap();
    let unreadable = remove(true).await;
    assert!(!unreadable.status.success());
    assert!(
        String::from_utf8_lossy(&unreadable.stderr).contains("on that computer"),
        "{unreadable:?}"
    );
    fs::rename(there.join("saved"), &key).unwrap();
    let wrong = run_cli(&[
        "--data",
        data.to_str().unwrap(),
        "peer",
        "delete",
        "--finish",
        &"f".repeat(64),
        "--discard",
    ])
    .await;
    assert!(!wrong.status.success());
    assert_eq!(held_captures(&folder), 1);
    fs::remove_file(folder.join("lock")).unwrap();
    let deleted = remove(true).await;
    assert!(deleted.status.success(), "{deleted:?}");
    assert!(String::from_utf8_lossy(&deleted.stdout).contains("until its report expires"));
    assert!(!folder.exists());
    stop_peer(home).await;
}

#[cfg(unix)]
#[tokio::test]
async fn removing_a_computer_refuses_to_lose_its_only_pages_and_copies_them_when_it_can() {
    let dirs: [tempfile::TempDir; 2] = std::array::from_fn(|_| short_dir());
    let [home, there] = dirs.each_ref().map(|dir| dir.path());
    let data = ssh_computer(there);
    start_network(home, "Home").await;
    join(&data, &fleet_invitation(home).await).await;
    for data in [home, &data] {
        stop_peer(data).await;
    }
    record_page(&peer_dir(&data), "https://example.com/only", 1);
    let start = async |data: &Path| {
        succeed(&["--data", data.to_str().unwrap(), "peer", "start"], b"").await;
        wait_complete(&peer_dir(data)).await;
    };
    let limits = peer_dir(home).join("contribution.json");
    let offered = fs::read(&limits).unwrap();
    fs::write(&limits, r#"{"disk_bytes":1}"#).unwrap();
    start(home).await;
    start(&data).await;

    let client = Client::connect(&peer_dir(&data)).await.unwrap();
    let peer_id = client.status().await.unwrap().peer_id;
    let remove = async |full: bool| {
        let mut command = Command::new(owc_bin());
        if full {
            command.env("OWC_TEST_STALLED", "1");
        }
        command
            .env("OWC_DIRECT_ONLY", "1")
            .env("PATH", format!("{}:/usr/bin:/bin", there.display()))
            .args([
                "--data",
                home.to_str().unwrap(),
                "fleet",
                "remove",
                &peer_id,
                "--over",
                "studio",
            ])
            .output()
            .await
            .unwrap()
    };
    let refused = remove(true).await;
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(
        Client::connect(&peer_dir(&data))
            .await
            .unwrap()
            .status()
            .await
            .unwrap()
            .peer_id,
        peer_id
    );
    fs::write(&limits, offered).unwrap();
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert!(
        reason.contains("1 site (example.com)") && reason.contains("--discard"),
        "{reason}"
    );
    stop_peer(&data).await;
    let removed = remove(false).await;
    assert!(removed.status.success(), "{removed:?}");
    let result = String::from_utf8_lossy(&removed.stderr);
    assert!(
        result.contains("Only one copy")
            && result.contains("1 site (example.com)")
            && result.contains("until its report expires"),
        "{result}"
    );
    assert!(!peer_dir(&data).exists());
    let rows = wait_rows(&peer_dir(home), URLS, 1).await;
    assert_eq!(rows, [page("only")]);
    stop_peer(home).await;
}

#[tokio::test]
async fn moving_away_never_deletes_the_only_copy_of_a_page_someone_else_fetched_unasked() {
    let dirs: [tempfile::TempDir; 3] = std::array::from_fn(|_| short_dir());
    let [home, mine, stranger] = dirs.each_ref().map(|dir| dir.path());
    start_network(home, "Home").await;
    start_network(mine, "Shared").await;
    let public = succeed(
        &["--data", mine.to_str().unwrap(), "network", "invite"],
        b"",
    )
    .await;
    join(stranger, &public).await;
    share_a_page_each([mine, stranger]).await;
    let invitation = fleet_invitation(home).await;
    let move_away = async |discard: &[&str]| {
        let mut child = Command::new(owc_bin())
            .env("OWC_DIRECT_ONLY", "1")
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .env("OWC_TEST_STALLED", "1")
            .args(["--data", mine.to_str().unwrap(), "join", "--stdin", "--yes"])
            .args(discard)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&invitation).await.unwrap();
        drop(stdin);
        let output = child.wait_with_output().await.unwrap();
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), said)
    };
    let kept = async |reason: &str| {
        let (moved, said) = move_away(&[]).await;
        assert!(!moved && said.contains(reason), "{said}");
        for part in ["1 site (example.com)", "Nothing was deleted", "--discard"] {
            assert!(said.contains(part), "{said}");
        }
        let rows = wait_rows(&peer_dir(mine), URLS, 2).await;
        assert_eq!(rows, [page("one"), page("two")]);
    };

    stop_peer(stranger).await;
    kept("could not reach another computer").await;
    let stranger = stranger.to_str().unwrap();
    succeed(&["--data", stranger, "peer", "start"], b"").await;
    wait_complete(&peer_dir(Path::new(stranger))).await;
    succeed(&["--data", stranger, "peer", "delete", "--yes"], b"").await;
    kept("There is no other computer in this network").await;

    let (moved, said) = move_away(&["--discard"]).await;
    assert!(moved, "{said}");
    wait_moved(mine).await;
    let rows = wait_rows(&peer_dir(home), URLS, 1).await;
    assert_eq!(rows, [page("one")]);
    for data in [home, mine] {
        stop_peer(data).await;
    }
}

#[tokio::test]
async fn removed_peer_reports_lock_rejoins_same_network_keeping_captures_and_moves_to_solo_afresh()
{
    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    let created = run_cli(&[
        "--data",
        host_data,
        "network",
        "create",
        "--name",
        "Removal Lab",
        "--yes",
    ])
    .await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;
    let host_status = Client::connect(&host_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();

    let fleet_invite_file = host_dir.path().join("fleet.invite");
    let invite_out = run_cli(&[
        "--data",
        host_data,
        "fleet",
        "invite",
        fleet_invite_file.to_str().unwrap(),
    ])
    .await;
    assert!(
        invite_out.status.success(),
        "{}",
        String::from_utf8_lossy(&invite_out.stderr)
    );
    let fleet_ticket = fs::read_to_string(&fleet_invite_file).unwrap();

    let net_invite_out = run_cli(&["--data", host_data, "network", "invite"]).await;
    assert!(net_invite_out.status.success());
    let network_ticket = String::from_utf8(net_invite_out.stdout).unwrap();

    let member_dir = short_dir();
    let member_data = member_dir.path().to_str().unwrap();
    let joined = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        fleet_ticket.as_bytes(),
    )
    .await;
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let member_peer = peer_dir(member_dir.path());
    wait_complete(&member_peer).await;
    let original = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(original.network_id, host_status.network_id);
    assert_eq!(original.fleet_id, host_status.fleet_id);
    assert_ne!(original.peer_id, host_status.peer_id);

    let wait_connected = async |peer: &Path, other: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status.neighbours.contains_key(other)
            {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("peers did not connect in time");
    };
    wait_connected(&host_peer, &original.peer_id).await;
    wait_connected(&member_peer, &host_status.peer_id).await;

    let removed = run_cli(&["--data", host_data, "fleet", "remove", &original.peer_id]).await;
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );

    let wait_removed = async |peer: &Path| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status
                    .effective_lock()
                    .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork)
            {
                return status;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("removed peer did not lock in time");
    };
    let locked_status = wait_removed(&member_peer).await;
    assert_eq!(locked_status.waiting(), None);
    assert!(locked_status.neighbours.is_empty());

    let status_text = run_cli(&["--data", member_data, "status"]).await;
    assert!(status_text.status.success());
    let printed = String::from_utf8_lossy(&status_text.stdout);
    assert!(printed.contains("removed from the network"), "{printed}");
    assert!(printed.contains("Removed from the network"), "{printed}");
    assert!(printed.contains("Join again or start afresh"), "{printed}");
    assert!(
        !printed.contains("None of the contacts in your invitation"),
        "{printed}"
    );
    assert!(!printed.contains("looking for other peers"), "{printed}");

    let status_json = run_cli(&["--data", member_data, "status", "--json"]).await;
    assert!(status_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    assert_eq!(parsed["peer"]["lock"]["reason"], "removedFromNetwork");
    assert_eq!(parsed["peer"]["complete"], false);

    for cmd in [
        vec!["--data", member_data, "sql", "SELECT 1"],
        vec!["--data", member_data, "query", "example"],
        vec!["--data", member_data, "crawl", "https://example.test/*"],
    ] {
        let out = run_cli(&cmd).await;
        assert!(!out.status.success(), "expected failure for {cmd:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("Removed from the network"), "{err}");
    }

    stop_peer(member_dir.path()).await;
    {
        let (_, _, mut store) = Membership::open_store(&member_peer).unwrap();
        let seg =
            Segment::of(&url::Url::parse("https://unique-rejoin.test/page").unwrap()).unwrap();
        let html = b"<html><head><title>Unique Rejoin Page</title></head><body>Only on removed computer</body></html>";
        let mut rec = CaptureRecord::new(
            "https://unique-rejoin.test/page",
            1_700_000_010_000_000_000,
            "r1",
        );
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
    }

    let refused_delete = run_cli(&["--data", member_data, "peer", "delete", "--yes"]).await;
    assert!(!refused_delete.status.success());
    let delete_err = String::from_utf8_lossy(&refused_delete.stderr);
    assert!(
        delete_err.contains("removed from its network"),
        "{delete_err}"
    );
    assert!(delete_err.contains("WARC"), "{delete_err}");
    assert!(delete_err.contains("owc join"), "{delete_err}");
    assert!(
        delete_err.contains("owc network create --solo"),
        "{delete_err}"
    );

    let restarted = run_cli(&["--data", member_data, "peer", "start"]).await;
    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    wait_removed(&member_peer).await;

    let rejoin_out = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        fleet_ticket.as_bytes(),
    )
    .await;
    assert!(
        rejoin_out.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin_out.stderr)
    );
    let rejoin_stdout = String::from_utf8_lossy(&rejoin_out.stdout);
    assert!(!rejoin_stdout.contains("Contacts added"), "{rejoin_stdout}");
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;

    let rejoined = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_ne!(rejoined.peer_id, original.peer_id);
    assert_eq!(rejoined.network_id, host_status.network_id);
    assert_eq!(rejoined.fleet_id, host_status.fleet_id);
    assert_eq!(rejoined.effective_lock(), None);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_peer,
            "SELECT url FROM pages WHERE url = 'https://unique-rejoin.test/page'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rejoined capture never reached the network"
        );
        sleep(Duration::from_millis(200)).await;
    }

    let removed_again = run_cli(&["--data", host_data, "fleet", "remove", &rejoined.peer_id]).await;
    assert!(removed_again.status.success());
    wait_removed(&member_peer).await;

    let net_rejoin = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        network_ticket.as_bytes(),
    )
    .await;
    assert!(
        net_rejoin.status.success(),
        "{}",
        String::from_utf8_lossy(&net_rejoin.stderr)
    );
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;
    let fresh_fleet = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_ne!(fresh_fleet.peer_id, rejoined.peer_id);
    assert_eq!(fresh_fleet.network_id, host_status.network_id);
    assert_ne!(fresh_fleet.fleet_id, host_status.fleet_id);
    assert_eq!(fresh_fleet.effective_lock(), None);

    let solo_member_dir = short_dir();
    let solo_member_data = solo_member_dir.path().to_str().unwrap();
    let joined_solo_candidate = run_cli_stdin(
        &["--data", solo_member_data, "join", "--stdin", "--yes"],
        fleet_ticket.as_bytes(),
    )
    .await;
    assert!(joined_solo_candidate.status.success());
    let solo_member_peer = peer_dir(solo_member_dir.path());
    wait_complete(&solo_member_peer).await;
    let solo_orig = Client::connect(&solo_member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    wait_connected(&host_peer, &solo_orig.peer_id).await;

    let removed_for_solo =
        run_cli(&["--data", host_data, "fleet", "remove", &solo_orig.peer_id]).await;
    assert!(removed_for_solo.status.success());
    wait_removed(&solo_member_peer).await;

    stop_peer(solo_member_dir.path()).await;
    {
        let (_, _, mut store) = Membership::open_store(&solo_member_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://kept-solo.test/page").unwrap()).unwrap();
        let html =
            b"<html><head><title>Kept Solo</title></head><body>Kept in solo mode</body></html>";
        let mut rec = CaptureRecord::new(
            "https://kept-solo.test/page",
            1_700_000_020_000_000_000,
            "s1",
        );
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
    }

    let afresh = run_cli(&[
        "--data",
        solo_member_data,
        "network",
        "create",
        "--solo",
        "--yes",
    ])
    .await;
    assert!(
        afresh.status.success(),
        "{}",
        String::from_utf8_lossy(&afresh.stderr)
    );
    wait_complete(&solo_member_peer).await;
    wait_moved(solo_member_dir.path()).await;

    let solo_after = Client::connect(&solo_member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert!(solo_after.is_solo());
    assert_ne!(solo_after.peer_id, solo_orig.peer_id);
    assert_eq!(solo_after.effective_lock(), None);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &solo_member_peer,
            "SELECT url FROM pages WHERE url = 'https://kept-solo.test/page'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "capture was not preserved in solo mode"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(host_dir.path()).await;
    stop_peer(member_dir.path()).await;
    stop_peer(solo_member_dir.path()).await;
}

#[tokio::test]
async fn same_network_rejoin_preserves_other_fleets_sole_copy_and_original_capture_ids() {
    let hex = |bytes: &[u8; 32]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let wait_connected = async |peer: &Path, other: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status.neighbours.contains_key(other)
            {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("peers did not connect in time");
    };
    let wait_removed = async |peer: &Path| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status
                    .effective_lock()
                    .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork)
            {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("removed peer did not lock in time");
    };

    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "network",
            "create",
            "--name",
            "Preserve Lab",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;
    let host_status = Client::connect(&host_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();

    let fleet_invite_file = host_dir.path().join("fleet.invite");
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "fleet",
            "invite",
            fleet_invite_file.to_str().unwrap(),
        ])
        .await
        .status
        .success()
    );
    let fleet_ticket = fs::read_to_string(&fleet_invite_file).unwrap();
    let net_invite_out = run_cli(&["--data", host_data, "network", "invite"]).await;
    assert!(net_invite_out.status.success());
    let network_ticket = String::from_utf8(net_invite_out.stdout).unwrap();

    let other_dir = short_dir();
    let other_data = other_dir.path().to_str().unwrap();
    assert!(
        run_cli_stdin(
            &[
                "--data",
                other_data,
                "join",
                "--stdin",
                "--yes",
                "--no-start"
            ],
            network_ticket.as_bytes(),
        )
        .await
        .status
        .success()
    );
    let other_peer = peer_dir(other_dir.path());
    let (other_saved, _) = Membership::load(&other_peer).unwrap();
    let other_fleet_id = other_saved.fleet_id.to_string();
    assert_ne!(other_fleet_id, host_status.fleet_id);
    {
        let (_, _, mut store) = Membership::open_store(&other_peer).unwrap();
        for (url, ts, title) in [
            (
                "https://other-fleet-sole.test/page",
                1_700_000_030_000_000_000i64,
                "Sole Other Fleet",
            ),
            (
                "https://other-fleet-net-rejoin.test/page",
                1_700_000_031_000_000_000i64,
                "Other Fleet Net Rejoin",
            ),
        ] {
            let seg = Segment::of(&url::Url::parse(url).unwrap()).unwrap();
            let html =
                format!("<html><head><title>{title}</title></head><body>{title}</body></html>");
            let mut rec = CaptureRecord::new(url, ts, "o1");
            rec.http_status = Some(200);
            rec.media_type = Some("text/html".into());
            rec.format = Some("html".into());
            rec.response_headers = vec![header(b"content-type", b"text/html")];
            store
                .record_response(&seg, rec, Some(html.as_bytes()), Some(html.as_bytes()))
                .unwrap();
        }
    }
    owc::moving::seal_store(&other_peer).unwrap();

    stop_peer(host_dir.path()).await;
    let shared_url = "https://fleet-a-shared.test/page";
    let shared_id = {
        let (_, _, mut store) = Membership::open_store(&host_peer).unwrap();
        let seg = Segment::of(&url::Url::parse(shared_url).unwrap()).unwrap();
        let html = b"<html><head><title>Shared Fleet A</title></head><body>Shared</body></html>";
        let mut rec = CaptureRecord::new(shared_url, 1_700_000_032_000_000_000, "a1");
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        let kept = store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
        hex(&kept.capture_id)
    };
    owc::moving::seal_store(&host_peer).unwrap();
    let shared_warc = {
        let mut files = Vec::new();
        collect_warc_files(&host_peer.join("archive"), &mut files);
        assert_eq!(files.len(), 1);
        files.remove(0)
    };
    let shared_rel = shared_warc
        .strip_prefix(host_peer.join("archive"))
        .unwrap()
        .to_path_buf();
    let shared_bytes = fs::read(&shared_warc).unwrap();
    assert!(
        run_cli(&["--data", host_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&host_peer).await;

    let member_dir = short_dir();
    let member_data = member_dir.path().to_str().unwrap();
    assert!(
        run_cli_stdin(
            &["--data", member_data, "join", "--stdin", "--yes"],
            fleet_ticket.as_bytes(),
        )
        .await
        .status
        .success()
    );
    let member_peer = peer_dir(member_dir.path());
    wait_complete(&member_peer).await;
    let member_orig = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    wait_connected(&host_peer, &member_orig.peer_id).await;

    assert!(
        run_cli(&["--data", host_data, "fleet", "remove", &member_orig.peer_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_peer).await;
    stop_peer(member_dir.path()).await;

    let mut other_warcs = Vec::new();
    collect_warc_files(&other_peer.join("archive"), &mut other_warcs);
    assert_eq!(other_warcs.len(), 2);
    let mut sole_warc = None;
    let mut net_rejoin_warc = None;
    for path in other_warcs {
        let raw = fs::read(&path).unwrap();
        let entries = scan_capture_ranges(&raw).unwrap();
        assert_eq!(entries.len(), 1);
        let rel = path
            .strip_prefix(other_peer.join("archive"))
            .unwrap()
            .to_path_buf();
        let cid = hex(&entries[0].capture_id);
        if entries[0].record.url == "https://other-fleet-sole.test/page" {
            sole_warc = Some((rel, raw, cid));
        } else {
            net_rejoin_warc = Some((rel, raw, cid));
        }
    }
    let (sole_rel, sole_bytes, sole_id) = sole_warc.unwrap();
    let (net_rel, net_bytes, net_rejoin_other_id) = net_rejoin_warc.unwrap();
    drop(other_dir);

    let sole_dest = member_peer.join("archive").join(&sole_rel);
    fs::create_dir_all(sole_dest.parent().unwrap()).unwrap();
    fs::write(&sole_dest, &sole_bytes).unwrap();

    let rejoin_fleet = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        fleet_ticket.as_bytes(),
    )
    .await;
    assert!(
        rejoin_fleet.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin_fleet.stderr)
    );
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_peer,
            "SELECT capture_id, fleet_id FROM captures WHERE url = 'https://other-fleet-sole.test/page'",
        )
        .await;
        if !rows.is_empty() {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][0], owc_control::Value::Text(sole_id.clone()));
            assert_eq!(rows[0][1], owc_control::Value::Text(other_fleet_id.clone()));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sole other-fleet capture did not survive same-network rejoin"
        );
        sleep(Duration::from_millis(200)).await;
    }

    let rejoined = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    wait_connected(&host_peer, &rejoined.peer_id).await;
    assert!(
        run_cli(&["--data", host_data, "fleet", "remove", &rejoined.peer_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_peer).await;
    stop_peer(member_dir.path()).await;

    for (rel, raw) in [(&net_rel, &net_bytes), (&shared_rel, &shared_bytes)] {
        let dest = member_peer.join("archive").join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, raw).unwrap();
    }

    let rejoin_network = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        network_ticket.as_bytes(),
    )
    .await;
    assert!(
        rejoin_network.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin_network.stderr)
    );
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;
    let new_fleet = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_ne!(new_fleet.fleet_id, host_status.fleet_id);
    assert_eq!(new_fleet.network_id, host_status.network_id);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let other_rows = query_sql(
            &host_peer,
            "SELECT capture_id, fleet_id FROM captures WHERE url = 'https://other-fleet-net-rejoin.test/page'",
        )
        .await;
        let shared_rows = query_sql(
            &host_peer,
            "SELECT capture_id, fleet_id FROM captures WHERE url = 'https://fleet-a-shared.test/page'",
        )
        .await;
        if !other_rows.is_empty() && !shared_rows.is_empty() {
            assert_eq!(other_rows.len(), 1);
            assert_eq!(
                other_rows[0][0],
                owc_control::Value::Text(net_rejoin_other_id.clone())
            );
            assert_eq!(
                other_rows[0][1],
                owc_control::Value::Text(other_fleet_id.clone())
            );
            assert_eq!(shared_rows.len(), 1, "shared capture was duplicated");
            assert_eq!(
                shared_rows[0][0],
                owc_control::Value::Text(shared_id.clone())
            );
            assert_eq!(
                shared_rows[0][1],
                owc_control::Value::Text(host_status.fleet_id.clone())
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "captures missing after network rejoin"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(host_dir.path()).await;
    stop_peer(member_dir.path()).await;
}

#[tokio::test]
async fn removed_peer_during_unfinished_move_recovers_via_join_and_solo_keeping_all_captures() {
    let wait_connected = async |peer: &Path, other: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status.neighbours.contains_key(other)
            {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("peers did not connect in time");
    };
    let wait_removed = async |peer: &Path| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(client) = Client::connect(peer).await
                && let Ok(status) = client.status().await
                && status
                    .effective_lock()
                    .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork)
            {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("removed peer did not lock in time");
    };

    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "network",
            "create",
            "--name",
            "Staged Recovery Lab",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    let host_peer = peer_dir(host_dir.path());
    wait_complete(&host_peer).await;
    let fleet_invite_file = host_dir.path().join("fleet.invite");
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "fleet",
            "invite",
            fleet_invite_file.to_str().unwrap(),
        ])
        .await
        .status
        .success()
    );
    let fleet_ticket = fs::read_to_string(&fleet_invite_file).unwrap();

    for recover_to_solo in [false, true] {
        let solo_src_dir = short_dir();
        let solo_src_data = solo_src_dir.path().to_str().unwrap();
        assert!(
            run_cli(&[
                "--data",
                solo_src_data,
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
        let solo_src_peer = peer_dir(solo_src_dir.path());
        let (solo_saved, _) = Membership::load(&solo_src_peer).unwrap();
        let staged_url = if recover_to_solo {
            "https://staged-solo-recovery.test/page"
        } else {
            "https://staged-join-recovery.test/page"
        };
        {
            let (_, _, mut store) = Membership::open_store(&solo_src_peer).unwrap();
            let seg = Segment::of(&url::Url::parse(staged_url).unwrap()).unwrap();
            let html = b"<html><head><title>Staged</title></head><body>Staged page</body></html>";
            let mut rec = CaptureRecord::new(staged_url, 1_700_000_040_000_000_000, "st1");
            rec.http_status = Some(200);
            rec.media_type = Some("text/html".into());
            rec.format = Some("html".into());
            rec.response_headers = vec![header(b"content-type", b"text/html")];
            store
                .record_response(&seg, rec, Some(html), Some(html))
                .unwrap();
        }
        owc::moving::seal_store(&solo_src_peer).unwrap();

        let member_dir = short_dir();
        let member_data = member_dir.path().to_str().unwrap();
        assert!(
            run_cli_stdin(
                &["--data", member_data, "join", "--stdin", "--yes"],
                fleet_ticket.as_bytes(),
            )
            .await
            .status
            .success()
        );
        let member_peer = peer_dir(member_dir.path());
        wait_complete(&member_peer).await;
        let orig = Client::connect(&member_peer)
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        wait_connected(&host_peer, &orig.peer_id).await;

        assert!(
            run_cli(&["--data", host_data, "fleet", "remove", &orig.peer_id])
                .await
                .status
                .success()
        );
        wait_removed(&member_peer).await;
        stop_peer(member_dir.path()).await;

        let local_url = if recover_to_solo {
            "https://local-solo-recovery.test/page"
        } else {
            "https://local-join-recovery.test/page"
        };
        let (member_saved, _) = Membership::load(&member_peer).unwrap();
        {
            let (_, _, mut store) = Membership::open_store(&member_peer).unwrap();
            let seg = Segment::of(&url::Url::parse(local_url).unwrap()).unwrap();
            let html = b"<html><head><title>Local</title></head><body>Local page</body></html>";
            let mut rec = CaptureRecord::new(local_url, 1_700_000_041_000_000_000, "lc1");
            rec.http_status = Some(200);
            rec.media_type = Some("text/html".into());
            rec.format = Some("html".into());
            rec.response_headers = vec![header(b"content-type", b"text/html")];
            store
                .record_response(&seg, rec, Some(html), Some(html))
                .unwrap();
        }

        let staged_path = owc::moving::staged_dir(member_dir.path());
        fs::rename(&solo_src_peer, &staged_path).unwrap();
        owc::moving::write_manifest(
            &staged_path,
            &owc::moving::MoveManifest {
                source_peer: solo_saved.peer,
                source_network_id: solo_saved.network.network_id(),
                source_fleet_id: Some(solo_saved.fleet_id),
                target_peer: member_saved.peer,
                target_network_id: member_saved.network.network_id(),
                target_fleet_id: member_saved.fleet_id,
                total_captures: 1,
                imported_captures: 0,
            },
        )
        .unwrap();

        assert!(
            run_cli(&["--data", member_data, "peer", "start"])
                .await
                .status
                .success()
        );
        wait_removed(&member_peer).await;
        assert!(staged_path.exists());

        let recovered = if recover_to_solo {
            run_cli(&[
                "--data",
                member_data,
                "network",
                "create",
                "--solo",
                "--yes",
            ])
            .await
        } else {
            run_cli_stdin(
                &["--data", member_data, "join", "--stdin", "--yes"],
                fleet_ticket.as_bytes(),
            )
            .await
        };
        assert!(
            recovered.status.success(),
            "{}",
            String::from_utf8_lossy(&recovered.stderr)
        );
        wait_complete(&member_peer).await;
        wait_moved(member_dir.path()).await;

        let check_peer = if recover_to_solo {
            &member_peer
        } else {
            &host_peer
        };
        for expected_url in [staged_url, local_url] {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let rows = query_sql(
                    check_peer,
                    &format!("SELECT url FROM pages WHERE url = '{expected_url}'"),
                )
                .await;
                if !rows.is_empty() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing {expected_url} after recovery (solo={recover_to_solo})"
                );
                sleep(Duration::from_millis(200)).await;
            }
        }
        stop_peer(member_dir.path()).await;
    }

    stop_peer(host_dir.path()).await;
}

async fn wait_removed(peer: &Path) -> owc_control::StatusInfo {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(client) = Client::connect(peer).await
            && let Ok(status) = client.status().await
            && status
                .lock
                .as_ref()
                .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork)
        {
            return status;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("removed peer did not lock in time");
}

async fn wait_connected(peer: &Path, other: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(client) = Client::connect(peer).await
            && let Ok(status) = client.status().await
            && status.neighbours.contains_key(other)
        {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("peers did not connect in time");
}

#[tokio::test]
async fn failed_same_network_rejoin_preserves_original_chunks_and_reports_damage() {
    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    let host_peer = peer_dir(host_dir.path());

    assert!(
        run_cli(&[
            "--data",
            host_data,
            "network",
            "create",
            "--name",
            "SafeRejoinNet",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    wait_complete(&host_peer).await;

    let fleet_ticket = fleet_invitation(host_dir.path()).await;

    let member_dir = short_dir();
    let member_data = member_dir.path().to_str().unwrap();
    let member_peer = peer_dir(member_dir.path());
    assert!(
        run_cli_stdin(
            &["--data", member_data, "join", "--stdin", "--yes"],
            &fleet_ticket,
        )
        .await
        .status
        .success()
    );
    wait_complete(&member_peer).await;
    let member_id = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    wait_connected(&host_peer, &member_id).await;

    assert!(
        run_cli(&["--data", host_data, "fleet", "remove", &member_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_peer).await;
    stop_peer(member_dir.path()).await;

    {
        let (_, _, mut store) = Membership::open_store(&member_peer).unwrap();
        let seg1 = Segment::of(&url::Url::parse("https://keep-one.test/a").unwrap()).unwrap();
        let html1 = b"<html><head><title>Keep One</title></head><body>First chunk</body></html>";
        let mut rec1 =
            CaptureRecord::new("https://keep-one.test/a", 1_700_000_050_000_000_000, "s1");
        rec1.http_status = Some(200);
        rec1.media_type = Some("text/html".into());
        rec1.format = Some("html".into());
        rec1.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg1, rec1, Some(html1), Some(html1))
            .unwrap();
        store.seal_site(&seg1.site).unwrap();

        let seg2 = Segment::of(&url::Url::parse("https://keep-two.test/b").unwrap()).unwrap();
        let html2 = b"<html><head><title>Keep Two</title></head><body>Second chunk</body></html>";
        let mut rec2 =
            CaptureRecord::new("https://keep-two.test/b", 1_700_000_051_000_000_000, "s2");
        rec2.http_status = Some(200);
        rec2.media_type = Some("text/html".into());
        rec2.format = Some("html".into());
        rec2.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg2, rec2, Some(html2), Some(html2))
            .unwrap();
        store.seal_site(&seg2.site).unwrap();
    }

    let mut before_warcs = Vec::new();
    collect_warc_files(&member_peer.join("archive"), &mut before_warcs);
    before_warcs.sort();
    assert_eq!(before_warcs.len(), 2);
    let before_bytes: Vec<(std::path::PathBuf, Vec<u8>)> = before_warcs
        .iter()
        .map(|p| (p.clone(), fs::read(p).unwrap()))
        .collect();

    let blocker = member_peer.join("solo-import.json");
    fs::create_dir(&blocker).unwrap();
    let failed_join = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        &fleet_ticket,
    )
    .await;
    assert!(
        !failed_join.status.success(),
        "expected rejoin to fail when manifest path is blocked"
    );
    fs::remove_dir(&blocker).unwrap();

    let (still_saved, _) = Membership::load(&member_peer).unwrap();
    assert_eq!(still_saved.peer.to_string(), member_id);
    for (path, bytes) in &before_bytes {
        assert!(path.exists(), "missing original chunk {}", path.display());
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }

    let mut chunk2_path = None;
    for (path, bytes) in &before_bytes {
        let scanned = scan_capture_ranges(bytes).unwrap();
        if scanned
            .iter()
            .any(|entry| entry.record.url == "https://keep-two.test/b")
        {
            chunk2_path = Some(path.clone());
        }
    }
    let chunk2_path = chunk2_path.unwrap();
    let chunk2_rel = chunk2_path
        .strip_prefix(&member_peer)
        .unwrap()
        .to_path_buf();
    fs::write(&chunk2_path, b"corrupt-chunk-2").unwrap();

    let rejoin = run_cli_stdin(
        &["--data", member_data, "join", "--stdin", "--yes"],
        &fleet_ticket,
    )
    .await;
    assert!(
        rejoin.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin.stderr)
    );
    wait_complete(&member_peer).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = Client::connect(&member_peer)
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        if status
            .moving
            .as_ref()
            .and_then(|m| m.error.as_deref())
            .is_some_and(|e| e.contains("damaged old archive chunk"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected damaged chunk error after partial adoption: {status:?}"
        );
        sleep(Duration::from_millis(100)).await;
    }

    let staged_chunk2 = owc::moving::staged_dir(member_dir.path()).join(&chunk2_rel);
    assert!(staged_chunk2.exists());

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_peer,
            "SELECT url FROM pages WHERE url = 'https://keep-one.test/a'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected healthy chunk 1 to be adopted and queryable on network"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(member_dir.path()).await;
    stop_peer(host_dir.path()).await;
}

#[tokio::test]
async fn interrupted_move_preserves_segment_one_and_redirect_follows_across_removal() {
    let host_a_dir = short_dir();
    let host_a_data = host_a_dir.path().to_str().unwrap();
    let host_a_peer = peer_dir(host_a_dir.path());
    assert!(
        run_cli(&[
            "--data",
            host_a_data,
            "network",
            "create",
            "--name",
            "NetSegA",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    wait_complete(&host_a_peer).await;
    let ticket_a = fleet_invitation(host_a_dir.path()).await;

    let host_b_dir = short_dir();
    let host_b_data = host_b_dir.path().to_str().unwrap();
    let host_b_peer = peer_dir(host_b_dir.path());
    assert!(
        run_cli(&[
            "--data",
            host_b_data,
            "network",
            "create",
            "--name",
            "NetSegB",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    wait_complete(&host_b_peer).await;
    let ticket_b = fleet_invitation(host_b_dir.path()).await;

    let src_a_dir = short_dir();
    let src_a_data = src_a_dir.path().to_str().unwrap();
    let src_a_peer = peer_dir(src_a_dir.path());
    assert!(
        run_cli_stdin(
            &[
                "--data",
                src_a_data,
                "join",
                "--stdin",
                "--yes",
                "--no-start",
            ],
            &ticket_a,
        )
        .await
        .status
        .success()
    );
    let (src_a_saved, _) = Membership::load(&src_a_peer).unwrap();
    {
        let (_, _, mut store) = Membership::open_store(&src_a_peer).unwrap();
        let seg1 = Segment::from_key("segone.test/1");
        let html = b"<html><head><title>Seg One</title></head><body>Segment one page</body></html>";
        let mut rec = CaptureRecord::new(
            "https://segone.test/in-segment-one",
            1_700_000_060_000_000_000,
            "seg1",
        );
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg1, rec, Some(html), Some(html))
            .unwrap();
        store.seal_site(&seg1.site).unwrap();
    }

    let member_b_dir = short_dir();
    let member_b_data = member_b_dir.path().to_str().unwrap();
    let member_b_peer = peer_dir(member_b_dir.path());
    assert!(
        run_cli_stdin(
            &["--data", member_b_data, "join", "--stdin", "--yes"],
            &ticket_b,
        )
        .await
        .status
        .success()
    );
    wait_complete(&member_b_peer).await;
    let member_b_id = Client::connect(&member_b_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    wait_connected(&host_b_peer, &member_b_id).await;
    assert!(
        run_cli(&["--data", host_b_data, "fleet", "remove", &member_b_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_b_peer).await;
    stop_peer(member_b_dir.path()).await;

    let (member_b_saved, _) = Membership::load(&member_b_peer).unwrap();
    let staged_b = owc::moving::staged_dir(member_b_dir.path());
    fs::rename(&src_a_peer, &staged_b).unwrap();
    owc::moving::write_manifest(
        &staged_b,
        &owc::moving::MoveManifest {
            source_peer: src_a_saved.peer,
            source_network_id: src_a_saved.network.network_id(),
            source_fleet_id: Some(src_a_saved.fleet_id),
            target_peer: member_b_saved.peer,
            target_network_id: member_b_saved.network.network_id(),
            target_fleet_id: member_b_saved.fleet_id,
            total_captures: 1,
            imported_captures: 0,
        },
    )
    .unwrap();

    assert!(
        run_cli(&["--data", member_b_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_removed(&member_b_peer).await;
    assert!(staged_b.exists());

    let rejoin_a = run_cli_stdin(
        &["--data", member_b_data, "join", "--stdin", "--yes"],
        &ticket_a,
    )
    .await;
    assert!(
        rejoin_a.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin_a.stderr)
    );
    wait_complete(&member_b_peer).await;
    wait_moved(member_b_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_a_peer,
            "SELECT url FROM pages WHERE url = 'https://segone.test/in-segment-one'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected segment 1 capture to be queryable on Network A after rejoin"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(member_b_dir.path()).await;
    stop_peer(host_a_dir.path()).await;

    let has_seg1_segment = [&member_b_peer, &host_a_peer].iter().any(|dir| {
        Membership::open_store(dir)
            .map(|(_, _, store)| store.segments().iter().any(|s| s.site == "segone.test/1"))
            .unwrap_or(false)
    });
    assert!(
        has_seg1_segment,
        "expected segone.test/1 segment to be preserved on Network A"
    );

    let solo_src_dir = short_dir();
    let solo_src_data = solo_src_dir.path().to_str().unwrap();
    let solo_src_peer = peer_dir(solo_src_dir.path());
    assert!(
        run_cli(&[
            "--data",
            solo_src_data,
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
    let (solo_src_saved, _) = Membership::load(&solo_src_peer).unwrap();
    let old_redir_id = {
        let (_, _, mut store) = Membership::open_store(&solo_src_peer).unwrap();
        let seg =
            Segment::of(&url::Url::parse("https://redir-interrupted.test/old").unwrap()).unwrap();
        let mut redir = CaptureRecord::new(
            "https://redir-interrupted.test/old",
            1_700_000_070_000_000_000,
            "r1",
        );
        redir.http_status = Some(301);
        redir.redirect_url = Some("https://redir-interrupted.test/new".into());
        redir.response_headers = vec![header(b"location", b"https://redir-interrupted.test/new")];
        let redir_kept = store.record_response(&seg, redir, None, None).unwrap();
        store.seal_site(&seg.site).unwrap();

        let html = b"<html><head><title>Dest</title></head><body>Redirect target</body></html>";
        let mut dest = CaptureRecord::new(
            "https://redir-interrupted.test/new",
            1_700_000_071_000_000_000,
            "r1",
        );
        dest.http_status = Some(200);
        dest.follows = Some(redir_kept.capture_id.into());
        dest.media_type = Some("text/html".into());
        dest.format = Some("html".into());
        dest.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, dest, Some(html), Some(html))
            .unwrap();
        store.seal_site(&seg.site).unwrap();
        redir_kept.capture_id
    };

    let mut solo_warcs = Vec::new();
    collect_warc_files(&solo_src_peer.join("archive"), &mut solo_warcs);
    assert_eq!(solo_warcs.len(), 2);
    for path in &solo_warcs {
        let bytes = fs::read(path).unwrap();
        let scanned = scan_capture_ranges(&bytes).unwrap();
        if scanned
            .iter()
            .any(|entry| entry.record.url == "https://redir-interrupted.test/old")
        {
            fs::remove_file(path).unwrap();
        }
    }

    let member_b2_dir = short_dir();
    let member_b2_data = member_b2_dir.path().to_str().unwrap();
    let member_b2_peer = peer_dir(member_b2_dir.path());
    assert!(
        run_cli_stdin(
            &["--data", member_b2_data, "join", "--stdin", "--yes"],
            &ticket_b,
        )
        .await
        .status
        .success()
    );
    wait_complete(&member_b2_peer).await;
    let member_b2_id = Client::connect(&member_b2_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    wait_connected(&host_b_peer, &member_b2_id).await;
    assert!(
        run_cli(&["--data", host_b_data, "fleet", "remove", &member_b2_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_b2_peer).await;
    stop_peer(member_b2_dir.path()).await;

    let (member_b2_saved, _) = Membership::load(&member_b2_peer).unwrap();
    let moved_redir_id = {
        let (_, _, mut store) = Membership::open_store(&member_b2_peer).unwrap();
        let seg =
            Segment::of(&url::Url::parse("https://redir-interrupted.test/old").unwrap()).unwrap();
        let mut redir = CaptureRecord::new(
            "https://redir-interrupted.test/old",
            1_700_000_070_000_000_000,
            "r1",
        );
        redir.http_status = Some(301);
        redir.redirect_url = Some("https://redir-interrupted.test/new".into());
        redir.response_headers = vec![header(b"location", b"https://redir-interrupted.test/new")];
        let kept = store.record_response(&seg, redir, None, None).unwrap();
        store.seal_site(&seg.site).unwrap();
        kept.capture_id
    };

    let staged_b2 = owc::moving::staged_dir(member_b2_dir.path());
    fs::rename(&solo_src_peer, &staged_b2).unwrap();
    let old_hex: String = old_redir_id.iter().map(|b| format!("{b:02x}")).collect();
    let moved_hex: String = moved_redir_id.iter().map(|b| format!("{b:02x}")).collect();
    let follows_json = serde_json::to_vec(&BTreeMap::from([(old_hex, moved_hex)])).unwrap();
    fs::write(staged_b2.join("solo-follows.json"), follows_json).unwrap();
    owc::moving::write_manifest(
        &staged_b2,
        &owc::moving::MoveManifest {
            source_peer: solo_src_saved.peer,
            source_network_id: solo_src_saved.network.network_id(),
            source_fleet_id: Some(solo_src_saved.fleet_id),
            target_peer: member_b2_saved.peer,
            target_network_id: member_b2_saved.network.network_id(),
            target_fleet_id: member_b2_saved.fleet_id,
            total_captures: 2,
            imported_captures: 1,
        },
    )
    .unwrap();

    assert!(
        run_cli(&["--data", member_b2_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_removed(&member_b2_peer).await;
    assert!(staged_b2.exists());

    let rejoin_b = run_cli_stdin(
        &["--data", member_b2_data, "join", "--stdin", "--yes"],
        &ticket_b,
    )
    .await;
    assert!(
        rejoin_b.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin_b.stderr)
    );
    wait_complete(&member_b2_peer).await;
    wait_moved(member_b2_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_b_peer,
            "SELECT url FROM pages WHERE url = 'https://redir-interrupted.test/new'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected redirect target to reach Network B"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(member_b2_dir.path()).await;
    stop_peer(host_b_dir.path()).await;

    let mut warcs = Vec::new();
    collect_warc_files(&host_b_peer.join("archive"), &mut warcs);
    collect_warc_files(&member_b2_peer.join("archive"), &mut warcs);
    let mut found_redir = false;
    let mut dest_follows = None;
    for path in warcs {
        let bytes = fs::read(&path).unwrap();
        let Ok(scanned) = scan_capture_ranges(&bytes) else {
            continue;
        };
        for entry in scanned {
            if entry.record.url == "https://redir-interrupted.test/old"
                && entry.capture_id == moved_redir_id
            {
                found_redir = true;
            }
            if entry.record.url == "https://redir-interrupted.test/new" {
                let slice = &bytes[entry.range.start as usize..entry.range.end as usize];
                let verified = signed_capture(slice, entry.capture_id).unwrap();
                dest_follows = verified.record().follows.map(|f| *f);
            }
        }
    }
    assert!(
        found_redir,
        "expected original moved redirect capture to survive in Network B"
    );
    assert_eq!(
        dest_follows,
        Some(moved_redir_id),
        "expected redirect target to keep follows link to moved redirect capture ID"
    );
}

#[tokio::test]
async fn same_network_adoption_repairs_corrupted_destination_chunk_instead_of_deleting_source() {
    let host_dir = short_dir();
    let host_data = host_dir.path().to_str().unwrap();
    let host_peer = peer_dir(host_dir.path());
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "network",
            "create",
            "--name",
            "RepairAdoptNet",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    wait_complete(&host_peer).await;
    let fleet_ticket = fleet_invitation(host_dir.path()).await;

    let member_dir = short_dir();
    let member_data = member_dir.path().to_str().unwrap();
    let member_peer = peer_dir(member_dir.path());
    assert!(
        run_cli_stdin(
            &["--data", member_data, "join", "--stdin", "--yes"],
            &fleet_ticket,
        )
        .await
        .status
        .success()
    );
    wait_complete(&member_peer).await;
    let member_id = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    wait_connected(&host_peer, &member_id).await;

    assert!(
        run_cli(&["--data", host_data, "fleet", "remove", &member_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_peer).await;
    stop_peer(member_dir.path()).await;

    let (chunk_site, chunk_meta, good_bytes) = {
        let (_, _, mut store) = Membership::open_store(&member_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://repair-dest.test/page").unwrap()).unwrap();
        let html = b"<html><head><title>Repair Dest</title></head><body>Intact body</body></html>";
        let mut rec = CaptureRecord::new(
            "https://repair-dest.test/page",
            1_700_000_080_000_000_000,
            "rd1",
        );
        rec.http_status = Some(200);
        rec.media_type = Some("text/html".into());
        rec.format = Some("html".into());
        rec.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, rec, Some(html), Some(html))
            .unwrap();
        store.seal_site(&seg.site).unwrap();
        let chunks = store.sealed_chunks(&seg.site).unwrap();
        assert_eq!(chunks.len(), 1);
        let mut warcs = Vec::new();
        collect_warc_files(&member_peer.join("archive"), &mut warcs);
        assert_eq!(warcs.len(), 1);
        (seg.site, chunks[0], fs::read(&warcs[0]).unwrap())
    };

    let rejoin = run_cli_stdin(
        &[
            "--data",
            member_data,
            "join",
            "--stdin",
            "--yes",
            "--no-start",
        ],
        &fleet_ticket,
    )
    .await;
    assert!(
        rejoin.status.success(),
        "{}",
        String::from_utf8_lossy(&rejoin.stderr)
    );

    {
        let (_, _, mut dest_store) = Membership::open_store(&member_peer).unwrap();
        dest_store
            .receive_sealed(&chunk_site, chunk_meta, &good_bytes)
            .unwrap();
    }
    let mut dest_warcs = Vec::new();
    collect_warc_files(&member_peer.join("archive"), &mut dest_warcs);
    assert_eq!(dest_warcs.len(), 1);
    let dest_warc = dest_warcs[0].clone();
    let mut corrupted = good_bytes.clone();
    corrupted[0] ^= 0xff;
    fs::write(&dest_warc, &corrupted).unwrap();
    assert_ne!(fs::read(&dest_warc).unwrap(), good_bytes);

    assert!(
        run_cli(&["--data", member_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = query_sql(
            &host_peer,
            "SELECT url FROM pages WHERE url = 'https://repair-dest.test/page'",
        )
        .await;
        if !rows.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected repaired page to be queryable across network"
        );
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(member_dir.path()).await;
    stop_peer(host_dir.path()).await;

    let mut final_warcs = Vec::new();
    collect_warc_files(&member_peer.join("archive"), &mut final_warcs);
    collect_warc_files(&host_peer.join("archive"), &mut final_warcs);
    assert!(
        final_warcs
            .iter()
            .any(|p| fs::read(p).ok().as_deref() == Some(good_bytes.as_slice())),
        "expected intact bytes to survive after repairing corrupted destination chunk"
    );
    if dest_warc.exists() {
        assert_eq!(fs::read(&dest_warc).unwrap(), good_bytes);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restarting_interrupted_three_hop_move_preserves_redirect_follows_link() {
    use std::os::unix::fs::PermissionsExt;

    let solo_src_dir = short_dir();
    let solo_src_data = solo_src_dir.path().to_str().unwrap();
    let solo_src_peer = peer_dir(solo_src_dir.path());
    assert!(
        run_cli(&[
            "--data",
            solo_src_data,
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
    let (src_a_saved, _) = Membership::load(&solo_src_peer).unwrap();
    let old_redir_id_a = {
        let (_, _, mut store) = Membership::open_store(&solo_src_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://three-hop.test/old").unwrap()).unwrap();
        let mut redir = CaptureRecord::new(
            "https://three-hop.test/old",
            1_700_000_090_000_000_000,
            "h1",
        );
        redir.http_status = Some(301);
        redir.redirect_url = Some("https://three-hop.test/new".into());
        redir.response_headers = vec![header(b"location", b"https://three-hop.test/new")];
        let redir_kept = store.record_response(&seg, redir, None, None).unwrap();
        store.seal_site(&seg.site).unwrap();

        let html = b"<html><head><title>Hop One</title></head><body>Before restart</body></html>";
        let mut dest1 = CaptureRecord::new(
            "https://three-hop.test/new",
            1_700_000_091_000_000_000,
            "h1",
        );
        dest1.http_status = Some(200);
        dest1.follows = Some(redir_kept.capture_id.into());
        dest1.media_type = Some("text/html".into());
        dest1.format = Some("html".into());
        dest1.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, dest1, Some(html), Some(html))
            .unwrap();
        store.seal_site(&seg.site).unwrap();
        redir_kept.capture_id
    };

    let after_restart_warc = {
        let (_, _, mut store) = Membership::open_store(&solo_src_peer).unwrap();
        let seg =
            Segment::of(&url::Url::parse("https://three-hop.test/after-restart").unwrap()).unwrap();
        let html = b"<html><head><title>Hop Two</title></head><body>After restart</body></html>";
        let mut dest2 = CaptureRecord::new(
            "https://three-hop.test/after-restart",
            1_700_000_092_000_000_000,
            "h1",
        );
        dest2.http_status = Some(200);
        dest2.follows = Some(old_redir_id_a.into());
        dest2.media_type = Some("text/html".into());
        dest2.format = Some("html".into());
        dest2.response_headers = vec![header(b"content-type", b"text/html")];
        store
            .record_response(&seg, dest2, Some(html), Some(html))
            .unwrap();
        store.seal_site(&seg.site).unwrap();
        let mut warcs = Vec::new();
        collect_warc_files(&solo_src_peer.join("archive"), &mut warcs);
        let mut found = None;
        for path in warcs {
            let bytes = fs::read(&path).unwrap();
            let scanned = scan_capture_ranges(&bytes).unwrap();
            if scanned
                .iter()
                .any(|entry| entry.record.url == "https://three-hop.test/old")
            {
                fs::remove_file(&path).unwrap();
            } else if scanned
                .iter()
                .any(|entry| entry.record.url == "https://three-hop.test/after-restart")
            {
                let rel = path
                    .strip_prefix(solo_src_peer.join("archive"))
                    .unwrap()
                    .to_path_buf();
                fs::remove_file(&path).unwrap();
                found = Some((rel, bytes));
            }
        }
        found.unwrap()
    };

    let host_b_dir = short_dir();
    let host_b_data = host_b_dir.path().to_str().unwrap();
    let host_b_peer = peer_dir(host_b_dir.path());
    assert!(
        run_cli(&[
            "--data",
            host_b_data,
            "network",
            "create",
            "--name",
            "ThreeHopB",
            "--yes",
        ])
        .await
        .status
        .success()
    );
    wait_complete(&host_b_peer).await;
    let ticket_b = fleet_invitation(host_b_dir.path()).await;

    let member_dir = short_dir();
    let member_data = member_dir.path().to_str().unwrap();
    let member_peer = peer_dir(member_dir.path());
    assert!(
        run_cli_stdin(
            &["--data", member_data, "join", "--stdin", "--yes"],
            &ticket_b,
        )
        .await
        .status
        .success()
    );
    wait_complete(&member_peer).await;
    let member_b_id = Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    wait_connected(&host_b_peer, &member_b_id).await;
    assert!(
        run_cli(&["--data", host_b_data, "fleet", "remove", &member_b_id])
            .await
            .status
            .success()
    );
    wait_removed(&member_peer).await;
    stop_peer(member_dir.path()).await;
    stop_peer(host_b_dir.path()).await;

    let (member_b_saved, _) = Membership::load(&member_peer).unwrap();
    let moved_redir_id_b = {
        let (_, _, mut store) = Membership::open_store(&member_peer).unwrap();
        let seg = Segment::of(&url::Url::parse("https://three-hop.test/old").unwrap()).unwrap();
        let mut redir = CaptureRecord::new(
            "https://three-hop.test/old",
            1_700_000_090_000_000_000,
            "h1",
        );
        redir.http_status = Some(301);
        redir.redirect_url = Some("https://three-hop.test/new".into());
        redir.response_headers = vec![header(b"location", b"https://three-hop.test/new")];
        let kept = store.record_response(&seg, redir, None, None).unwrap();
        store.seal_site(&seg.site).unwrap();
        kept.capture_id
    };

    let staged_b = owc::moving::staged_dir(member_dir.path());
    fs::rename(&solo_src_peer, &staged_b).unwrap();
    let old_hex: String = old_redir_id_a.iter().map(|b| format!("{b:02x}")).collect();
    let moved_hex: String = moved_redir_id_b
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let expected_a_to_b = serde_json::to_vec(&BTreeMap::from([(old_hex, moved_hex)])).unwrap();
    fs::write(staged_b.join("solo-follows.json"), &expected_a_to_b).unwrap();
    owc::moving::write_manifest(
        &staged_b,
        &owc::moving::MoveManifest {
            source_peer: src_a_saved.peer,
            source_network_id: src_a_saved.network.network_id(),
            source_fleet_id: Some(src_a_saved.fleet_id),
            target_peer: member_b_saved.peer,
            target_network_id: member_b_saved.network.network_id(),
            target_fleet_id: member_b_saved.fleet_id,
            total_captures: 2,
            imported_captures: 1,
        },
    )
    .unwrap();

    let to_solo = run_cli(&[
        "--data",
        member_data,
        "network",
        "create",
        "--solo",
        "--yes",
        "--no-start",
    ])
    .await;
    assert!(
        to_solo.status.success(),
        "{}",
        String::from_utf8_lossy(&to_solo.stderr)
    );

    let prev_dir = staged_b.join(owc::moving::PREVIOUS_DIR);
    let mut prev_warcs = Vec::new();
    collect_warc_files(&prev_dir.join("archive"), &mut prev_warcs);
    assert_eq!(prev_warcs.len(), 1);
    let prev_day_dir = prev_warcs[0].parent().unwrap().to_path_buf();
    fs::set_permissions(&prev_day_dir, fs::Permissions::from_mode(0o500)).unwrap();

    assert!(
        run_cli(&["--data", member_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&member_peer).await;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = Client::connect(&member_peer)
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        if status
            .moving
            .as_ref()
            .and_then(|m| m.error.as_deref())
            .is_some_and(|e| e.contains("removing moved chunk"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected run 1 to pause on read-only previous-import dir: {status:?}"
        );
        sleep(Duration::from_millis(100)).await;
    }

    stop_peer(member_dir.path()).await;
    fs::set_permissions(&prev_day_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let on_disk_a_to_b = fs::read(prev_dir.join("solo-follows.json")).unwrap();
    assert_eq!(
        on_disk_a_to_b, expected_a_to_b,
        "expected previous-import solo-follows.json to stay untouched as A->B"
    );

    let after_restart_path = prev_dir.join("archive").join(&after_restart_warc.0);
    fs::create_dir_all(after_restart_path.parent().unwrap()).unwrap();
    fs::write(&after_restart_path, &after_restart_warc.1).unwrap();

    assert!(
        run_cli(&["--data", member_data, "peer", "start"])
            .await
            .status
            .success()
    );
    wait_complete(&member_peer).await;
    wait_moved(member_dir.path()).await;
    stop_peer(member_dir.path()).await;

    let mut final_warcs = Vec::new();
    collect_warc_files(&member_peer.join("archive"), &mut final_warcs);
    let mut redir_id_c = None;
    let mut after_restart_follows = None;
    for path in final_warcs {
        let bytes = fs::read(&path).unwrap();
        let Ok(scanned) = scan_capture_ranges(&bytes) else {
            continue;
        };
        for entry in scanned {
            if entry.record.url == "https://three-hop.test/old" {
                redir_id_c = Some(entry.capture_id);
            }
            if entry.record.url == "https://three-hop.test/after-restart" {
                let slice = &bytes[entry.range.start as usize..entry.range.end as usize];
                let verified = signed_capture(slice, entry.capture_id).unwrap();
                after_restart_follows = verified.record().follows.map(|f| *f);
            }
        }
    }
    assert!(
        redir_id_c.is_some(),
        "expected moved redirect capture to exist in target network C"
    );
    assert_ne!(redir_id_c, Some(moved_redir_id_b));
    assert_eq!(
        after_restart_follows, redir_id_c,
        "expected capture imported after restart to keep exact composed follows link to C"
    );
}
