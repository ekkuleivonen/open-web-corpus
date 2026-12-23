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
use owc_store::{CaptureRecord, Segment, header};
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

    stop_peer(solo_dir.path()).await;
    stop_peer(host_dir.path()).await;
}

#[tokio::test]
async fn crash_between_staging_renames_recovers_solo_peer_and_fleet_views_keep_existing() {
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
    assert!(!peer.exists());

    let status_out = run_cli(&["--data", data, "status", "--json"]).await;
    assert!(status_out.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["peer"]["peerId"], before.peer.to_string());
    assert_eq!(status_json["peer"]["solo"], true);
    assert!(peer.exists());
    assert!(!staged.exists());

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

    let started = run_cli(&["--data", data, "peer", "start"]).await;
    assert!(started.status.success());
    wait_complete(&peer).await;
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

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let views = Client::connect(&peer)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap();
        let has_shared = views.iter().find(|v| v.name == "shared_name");
        let has_unique = views.iter().find(|v| v.name == "unique_solo");
        if let (Some(shared), Some(_)) = (has_shared, has_unique) {
            assert_eq!(shared.description, "Existing fleet view");
            assert_eq!(shared.sql, "SELECT url FROM pages LIMIT 1");
            break;
        }
        assert!(Instant::now() < deadline, "views did not sync: {views:?}");
        sleep(Duration::from_millis(200)).await;
    }

    stop_peer(dir.path()).await;
    stop_peer(host_dir.path()).await;
}
