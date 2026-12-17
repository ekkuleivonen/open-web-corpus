use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use owc_control::{ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, peer_dir, socket_path};
use owc_store::{CaptureRecord, Part, Store};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::sleep;

#[allow(dead_code)]
mod wait;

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
    Command::new(owc_bin()).args(args).output().await.unwrap()
}

async fn create_stopped(data: &str) {
    let result = run_cli(&["--data", data, "network", "create", "--yes", "--no-start"]).await;
    assert!(result.status.success(), "{result:?}");
}

async fn wait_for_status(peer: &mut Child, data: &Path) -> String {
    let args = ["--data", data.to_str().unwrap(), "status"];
    wait::until("the status of the peer", || {
        let exited = peer.try_wait().unwrap();

        async move {
            assert_eq!(
                exited, None,
                "owc peer run stopped before its status was as awaited"
            );
            let output = run_cli(&args).await;
            let status = String::from_utf8(output.stdout).unwrap();
            output.status.success().then_some(status)
        }
    })
    .await
}

#[tokio::test]
async fn cli_peer_run_status_stop_and_lock_contention() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;
    let sock = socket_path(&peer_dir(dir.path()));

    let before = run_cli(&["--data", data_arg, "status"]).await;
    assert!(!before.status.success());
    let stderr = String::from_utf8_lossy(&before.stderr);
    assert!(stderr.contains("status stopped"));
    assert!(stderr.contains(&format!("owc --data {data_arg} peer start")));
    let logs = run_cli(&["--data", data_arg, "logs"]).await;
    assert!(!logs.status.success() && logs.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&logs.stderr);
    assert!(stderr.contains("peer is not running"), "{stderr}");
    assert!(stderr.contains(&format!("owc --data {data_arg} peer start")));

    let mut first = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let status = wait_for_status(&mut first, dir.path()).await;
    assert!(status.contains("neighbours 0"));
    assert!(status.contains("status running"));
    assert!(status.contains("active crawls 0"));
    let peer = line_value(&status, "peer ").unwrap().to_owned();

    let logs = run_cli(&["--data", data_arg, "logs"]).await;
    assert!(logs.status.success(), "{logs:?}");
    let readable = String::from_utf8(logs.stdout).unwrap();
    let started = readable.lines().next().unwrap();
    assert!(
        started.contains(" peer_started ") && started.ends_with(&format!(" peer={peer}")),
        "{readable}"
    );
    let json = |limit: &'static str| {
        let args = ["--data", data_arg, "logs", "--json", "--limit", limit];
        async move { run_cli(&args).await }
    };
    let all: serde_json::Value = serde_json::from_slice(&json("250").await.stdout).unwrap();
    assert_eq!(
        (all["version"].as_u64(), all["peerId"].as_str()),
        (Some(1), Some(peer.as_str()))
    );
    let entries = all["entries"].as_array().unwrap();
    assert_eq!(entries.last().unwrap()["fields"]["what"], "peer_started");
    let one: serde_json::Value = serde_json::from_slice(&json("1").await.stdout).unwrap();
    assert_eq!(one["entries"], serde_json::json!([entries[0]]));
    for limit in ["0", "251"] {
        let refused = json(limit).await;
        assert!(!refused.status.success() && refused.stdout.is_empty());
    }

    let second = run_cli(&["--data", data_arg, "peer", "run"]).await;
    assert!(!second.status.success());
    assert!(sock.exists());

    let still_up = run_cli(&["--data", data_arg, "status"]).await;
    assert!(still_up.status.success());

    let folder = peer_dir(dir.path());
    let lock = fs::File::open(folder.join("lock")).unwrap();
    owc_control::Client::connect(&folder)
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    lock.try_lock().unwrap();
    assert!(first.wait().await.unwrap().success());
    assert!(!sock.exists());

    let after = run_cli(&["--data", data_arg, "status"]).await;
    assert!(!after.status.success());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_cannot_claim_success_while_a_blocked_doctor_still_holds_the_store() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    create_stopped(data).await;
    let mut running = Command::new(owc_bin())
        .args(["--data", data, "peer", "run"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut running, dir.path()).await;
    let peer = peer_dir(dir.path());
    let index = peer.join("index");
    fs::create_dir_all(&index).unwrap();
    let pipe = index.join("parsed-v1.sqlite");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .await
            .unwrap()
            .success()
    );
    let doctor = tokio::spawn(owc_control::Client::connect(&peer).await.unwrap().doctor());
    wait::until("doctor to start its database check", || async {
        assert!(!doctor.is_finished());
        fs::read_dir(&index)
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".doctor-")
            })
            .then_some(())
    })
    .await;
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        owc_control::Client::connect(&peer).await.unwrap().stop(),
    )
    .await
    .unwrap();
    let lock = fs::File::open(peer.join("lock")).unwrap();
    assert!(lock.try_lock().is_err());
    let _unblock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe)
        .unwrap();
    assert!(running.wait().await.unwrap().success());
    lock.try_lock().unwrap();
    assert!(
        matches!(result, Err(owc_control::ClientError::Remote(error)) if error.error_code() == owc_control::ErrorCode::StorageFailed)
    );
}

fn store_with_failed_fetches(peer_dir: &Path) {
    let mut store = Store::open(peer_dir).unwrap();
    let part = Part::whole_site("example.com");
    for (url, status, flag) in [
        ("https://example.com/", Some(200), None),
        (
            "https://shop.example.com/pricing",
            Some(503),
            Some("http_error"),
        ),
        ("https://shop.example.com/cart", None, Some("network_error")),
    ] {
        let mut record = CaptureRecord::new(url, 1_780_000_000_000_000_000, "crawl-1");
        record.http_status = status;
        record.flag = flag.map(str::to_owned);
        store.record_response(&part, record, None, None).unwrap();
    }
    store.finish_index(&part).unwrap();
}

fn open_warc(peer: &Path) -> Option<std::path::PathBuf> {
    fs::read_dir(peer.join("archive"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("open-")
        })
}

async fn doctor(data: &str) -> (bool, String, serde_json::Value) {
    let readable = run_cli(&["--data", data, "doctor"]).await;
    let json = run_cli(&["--data", data, "doctor", "--json"]).await;
    assert_eq!(readable.status.success(), json.status.success());
    (
        readable.status.success(),
        String::from_utf8(readable.stdout).unwrap(),
        serde_json::from_slice(&json.stdout).unwrap(),
    )
}

#[tokio::test]
async fn doctor_reports_a_recovered_peer_healthy_and_names_each_damaged_file() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    let peer = peer_dir(dir.path());
    assert!(!run_cli(&["--data", data, "doctor"]).await.status.success());
    create_stopped(data).await;
    let mut store = Store::open(&peer).unwrap();
    let part = Part::whole_site("example.com");
    for (n, url) in ["https://example.com/terms", "https://example.com/privacy"]
        .into_iter()
        .enumerate()
    {
        let mut record = CaptureRecord::new(url, n as i64 + 1, "r1");
        record.http_status = Some(200);
        store
            .record_response(&part, record, Some(b"saved"), Some(b"saved"))
            .unwrap();
        if n == 0 {
            store.seal().unwrap().unwrap();
        }
    }
    store.finish_index(&part).unwrap();
    drop(store);
    let open = open_warc(&peer).unwrap();
    let committed = fs::metadata(&open).unwrap().len();
    let mut torn = fs::OpenOptions::new().append(true).open(&open).unwrap();
    std::io::Write::write_all(&mut torn, b"half of a record").unwrap();
    drop(torn);
    fs::write(
        peer.join("contribution.json"),
        br#"{"roles":["storage:archive","compute:parse","compute:sql","compute:crawl"]}"#,
    )
    .unwrap();
    let database = peer.join("index/parsed-v1.sqlite");
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch(
            "CREATE TABLE entries (holder BLOB NOT NULL, source BLOB NOT NULL, level INTEGER NOT NULL, position INTEGER NOT NULL, issued INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(holder, source, level, position)) WITHOUT ROWID",
        )
        .unwrap();
    fs::write(
        peer.join("index/visits-v1.sqlite"),
        b"left by an older build",
    )
    .unwrap();

    let mut running = Command::new(owc_bin())
        .args(["--data", data, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut running, dir.path()).await;
    if open.exists() {
        assert_eq!(fs::metadata(&open).unwrap().len(), committed);
    }

    let (healthy, text, json) = doctor(data).await;
    assert!(healthy, "{text}");
    assert!(
        text.contains("verified 2 signed captures and their bodies"),
        "{text}"
    );
    assert!(text.ends_with("healthy\n"), "{text}");
    let report = owc_control::Client::connect(&peer)
        .await
        .unwrap()
        .doctor()
        .await
        .unwrap();
    let settled = |mut report: serde_json::Value| {
        for file in report["sealed"].as_array_mut().unwrap() {
            file["copies"] = serde_json::Value::Null;
        }
        report
    };
    assert_eq!(
        settled(json),
        settled(serde_json::to_value(&report).unwrap())
    );
    assert_eq!(report.captures, 2);
    assert!(report.databases >= 1);
    let sealed = report
        .sealed
        .iter()
        .find(|file| file.kind == "archive")
        .unwrap();
    assert!(sealed.intact);

    let warc = std::path::PathBuf::from(&sealed.path);
    let mut bytes = fs::read(&warc).unwrap();
    let crc = bytes.len() - 8;
    bytes[crc] ^= 1;
    fs::write(&warc, &bytes).unwrap();
    let mut header = fs::read(&database).unwrap();
    header[..16].copy_from_slice(b"not a database!!");
    fs::write(&database, &header).unwrap();

    let (healthy, text, json) = doctor(data).await;
    assert!(!healthy, "{text}");
    assert!(!text.contains("healthy"), "{text}");
    let named: Vec<&str> = json["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| {
            assert!(problem["next"].as_str().unwrap().contains("backup"));
            problem["what"].as_str().unwrap()
        })
        .collect();
    assert!(named.contains(&sealed.path.as_str()), "{text}");
    assert!(named.contains(&database.to_str().unwrap()), "{text}");
    assert!(text.contains("next: keep the data folder"), "{text}");
    assert_eq!(fs::read(&warc).unwrap(), bytes);
    assert_eq!(fs::read(&database).unwrap(), header);

    let stopped = run_cli(&["--data", data, "peer", "stop"]).await;
    assert!(stopped.status.success());
    running.wait().await.unwrap();
}

#[tokio::test]
async fn cli_sql_answers_from_the_running_peers_store() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;
    store_with_failed_fetches(&peer_dir(dir.path()));
    let mut peer = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut peer, dir.path()).await;

    let failed = run_cli(&[
        "--data",
        data_arg,
        "sql",
        "SELECT url, flags FROM captures WHERE host = 'shop.example.com' AND flagged ORDER BY url",
    ])
    .await;
    assert!(failed.status.success(), "{failed:?}");
    let table = String::from_utf8(failed.stdout).unwrap();
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(
        lines[..3],
        [
            "url                               flags",
            "https://shop.example.com/cart     [\"network_error\"]",
            "https://shop.example.com/pricing  [\"http_error\"]",
        ]
    );
    assert!(lines[3].starts_with("(2 rows, "), "{table}");

    let big = run_cli(&[
        "--data",
        data_arg,
        "sql",
        "WITH t(n) AS (VALUES (1), (2), (3), (4), (5), (6), (7), (8), (9), (10)) SELECT repeat('x', 2000) AS x FROM t a, t b, t c",
    ])
    .await;
    assert!(big.status.success(), "{:?}", big.stderr);
    let table = String::from_utf8(big.stdout).unwrap();
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 1002);
    assert!(lines[1..1001].iter().all(|line| *line == "x".repeat(2000)));
    assert!(lines[1001].starts_with("(1000 rows, "), "{}", lines[1001]);

    let wide_row = run_cli(&["--data", data_arg, "sql", "SELECT repeat('x', 2000000)"]).await;
    assert!(wide_row.status.success(), "{:?}", wide_row.stderr);
    let table = String::from_utf8(wide_row.stdout).unwrap();
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1].len(), 2_000_000);

    let too_big = run_cli(&["--data", data_arg, "sql", "SELECT repeat('x', 85000000)"]).await;
    assert!(!too_big.status.success());
    assert!(
        String::from_utf8_lossy(&too_big.stderr).contains("narrow the query"),
        "{too_big:?}"
    );

    assert!(
        run_cli(&["--data", data_arg, "peer", "stop"])
            .await
            .status
            .success()
    );
    assert!(peer.wait().await.unwrap().success());
}

#[tokio::test]
async fn cli_recovers_after_sigkill_and_exits_cleanly_on_sigterm() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;
    let sock = socket_path(&peer_dir(dir.path()));

    let mut crashed = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut crashed, dir.path()).await;

    crashed.kill().await.unwrap();
    let _ = crashed.wait().await.unwrap();
    assert!(sock.exists());

    let dead_status = run_cli(&["--data", data_arg, "status"]).await;
    assert!(!dead_status.status.success());

    let mut recovered = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut recovered, dir.path()).await;

    let pid = recovered.id().unwrap().to_string();
    let kill = Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .await
        .unwrap();
    assert!(kill.success());

    let exit = recovered.wait().await.unwrap();
    assert!(exit.success());
    assert!(!sock.exists());
}

#[tokio::test]
async fn conflicting_flags_fail_in_clap() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    for invalid in [
        vec!["--data", data_arg, "sql"],
        vec!["--data", data_arg, "sql", "SELECT 1", "--file", "q.sql"],
        vec!["--data", data_arg, "crawl"],
        vec![
            "--data",
            data_arg,
            "crawl",
            "example.com/*",
            "--file",
            "p.txt",
        ],
        vec![
            "--data", data_arg, "crawl", "--file", "p.txt", "--limit", "5",
        ],
    ] {
        let output = run_cli(&invalid).await;
        assert_eq!(
            output.status.code(),
            Some(2),
            "{invalid:?} should fail parsing"
        );
    }
}

#[tokio::test]
async fn cli_peer_start_survives_sighup_and_handles_concurrent_starters() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;
    let peer_dir = peer_dir(dir.path());
    let sock = socket_path(&peer_dir);

    let start_args = ["--data", data_arg, "peer", "start"];
    let (first, second) = tokio::join!(run_cli(&start_args), run_cli(&start_args));
    let successes = [first.status.success(), second.status.success()]
        .into_iter()
        .filter(|ok| *ok)
        .count();
    assert_eq!(successes, 1, "exactly one concurrent peer start must win");

    let status = run_cli(&["--data", data_arg, "status"]).await;
    assert!(status.status.success());
    assert!(
        String::from_utf8(status.stdout)
            .unwrap()
            .contains("status running")
    );

    let log_mode = fs::metadata(peer_dir.join(RUN_DIR).join("peer.log"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(log_mode, 0o600);

    let stopped = run_cli(&["--data", data_arg, "peer", "stop"]).await;
    assert!(stopped.status.success());
    assert!(!sock.exists());

    let mut launcher = Command::new("python3")
        .args([
            "-c",
            "import signal, subprocess, sys, time; \
             signal.signal(signal.SIGHUP, signal.SIG_DFL); \
             subprocess.run([sys.argv[1], '--data', sys.argv[2], 'peer', 'start'], check=True, stdout=subprocess.DEVNULL); \
             print('READY', flush=True); \
             time.sleep(30)",
            owc_bin(),
            data_arg,
        ])
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut ready_line = String::new();
    BufReader::new(launcher.stdout.take().unwrap())
        .read_line(&mut ready_line)
        .await
        .unwrap();
    assert_eq!(ready_line.trim(), "READY");
    let launcher_pgid = launcher.id().unwrap();
    let hup = Command::new("kill")
        .args(["-HUP", "--", &format!("-{launcher_pgid}")])
        .status()
        .await
        .unwrap();
    assert!(hup.success());
    let launcher_exit = launcher.wait().await.unwrap();
    assert!(!launcher_exit.success(), "launcher must die on SIGHUP");
    sleep(Duration::from_millis(100)).await;

    let survived = run_cli(&["--data", data_arg, "status"]).await;
    assert!(survived.status.success(), "peer died after launcher SIGHUP");

    let stopped = run_cli(&["--data", data_arg, "peer", "stop"]).await;
    assert!(stopped.status.success());
    assert!(!sock.exists());

    let deep = dir.path().join("a".repeat(MAX_SOCKET_PATH_BYTES + 10));
    create_stopped(deep.to_str().unwrap()).await;
    let failed = run_cli(&["--data", deep.to_str().unwrap(), "peer", "start"]).await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("--data"));
}

#[tokio::test]
async fn cli_status_and_start_do_not_hang_on_unresponsive_socket() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;
    let peer_dir = peer_dir(dir.path());
    fs::create_dir_all(&peer_dir).unwrap();
    let listener = ControlListener::bind(&peer_dir).unwrap();
    let holder = tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok(stream) = listener.accept().await {
            kept.push(stream);
        }
    });

    let started = Instant::now();
    let listed = run_cli(&["--data", data_arg, "status", "--json"]).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(listed.status.success());
    assert!(
        String::from_utf8(listed.stdout)
            .unwrap()
            .contains("unresponsive")
    );

    let started = Instant::now();
    let peer_start = run_cli(&["--data", data_arg, "peer", "start"]).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!peer_start.status.success());
    assert!(String::from_utf8_lossy(&peer_start.stderr).contains("unresponsive"));

    holder.abort();
}

fn line_value<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .map(str::trim)
}

#[tokio::test]
async fn a_created_network_runs_under_the_peer_key_it_printed_and_is_made_only_once() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();

    for name in [" ", "Misleading\u{202e} text", "\nnew line"] {
        let invalid = run_cli(&[
            "--data", data_arg, "network", "create", "--yes", "--name", name,
        ])
        .await;
        assert!(!invalid.status.success());
        assert!(!peer_dir(dir.path()).exists());
    }
    let created = run_cli(&[
        "--data",
        data_arg,
        "network",
        "create",
        "--yes",
        "--name",
        "My collection",
        "--no-start",
    ])
    .await;
    assert!(created.status.success(), "{created:?}");
    let stopped = run_cli(&["--data", data_arg, "status"]).await;
    assert!(String::from_utf8_lossy(&stopped.stderr).contains("name My collection"));
    let created_peer = line_value(&String::from_utf8(created.stdout).unwrap(), "peer ")
        .unwrap()
        .to_owned();

    let again = run_cli(&[
        "--data",
        data_arg,
        "network",
        "create",
        "--yes",
        "--name",
        "My collection",
        "--no-start",
    ])
    .await;
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    let mut peer = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = wait_for_status(&mut peer, dir.path()).await;
    assert!(status.contains("name My collection"));
    assert_eq!(line_value(&status, "peer "), Some(created_peer.as_str()));

    let stopped = run_cli(&["--data", data_arg, "peer", "stop"]).await;
    assert!(stopped.status.success());
    assert!(peer.wait().await.unwrap().success());
}

#[tokio::test]
async fn start_cannot_create_or_replace_a_missing_or_damaged_identity() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    let start = ["--data", data, "peer", "start"];
    let folder = peer_dir(dir.path());
    assert!(!run_cli(&start).await.status.success());
    assert!(!folder.exists());
    let args = ["--data", data, "network", "create", "--yes", "--no-start"];
    let (one, two) = tokio::join!(run_cli(&args), run_cli(&args));
    assert_ne!(one.status.success(), two.status.success());
    let key = folder.join("peer.key");
    assert_eq!(
        fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(&key).unwrap();
    assert!(!run_cli(&start).await.status.success());
    assert!(!key.exists());
    for damaged in [vec![1, 2, 3], vec![0; 32]] {
        fs::write(&key, &damaged).unwrap();
        let failed = run_cli(&start).await;
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("peer.key"));
        assert_eq!(fs::read(&key).unwrap(), damaged);
    }
}

#[tokio::test]
async fn an_older_collection_is_neither_replaced_nor_adopted() {
    let dir = short_dir();
    let old = dir.path().join("networks/old");
    fs::create_dir_all(&old).unwrap();
    let evidence = old.join("evidence");
    fs::write(&evidence, b"keep").unwrap();
    let result = run_cli(&[
        "--data",
        dir.path().to_str().unwrap(),
        "network",
        "create",
        "--yes",
        "--no-start",
    ])
    .await;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("fresh --data"));
    assert!(!peer_dir(dir.path()).exists());
    assert_eq!(fs::read(&evidence).unwrap(), b"keep");
}

struct Computer(tempfile::TempDir);

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::process::Command::new(owc_bin())
            .arg("--data")
            .arg(self.0.path())
            .args(["peer", "stop"])
            .output();
    }
}

impl Computer {
    async fn join(&self, ticket: &str, args: &[&str]) -> std::process::Output {
        use tokio::io::AsyncWriteExt;
        let mut child = Command::new(owc_bin())
            .arg("--data")
            .arg(self.0.path())
            .args(["join", "--stdin"])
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
            .write_all(ticket.as_bytes())
            .await
            .unwrap();
        let output = child.wait_with_output().await.unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(bytes).contains(ticket.trim()));
        }
        output
    }

    async fn command(&self, args: &[&str]) -> std::process::Output {
        Command::new(owc_bin())
            .arg("--data")
            .arg(self.0.path())
            .args(args)
            .output()
            .await
            .unwrap()
    }

    async fn run(&self, args: &[&str]) -> String {
        let output = self.command(args).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    async fn status(&self) -> serde_json::Value {
        let result: serde_json::Value =
            serde_json::from_str(&self.run(&["status", "--json"]).await).unwrap();
        result["peer"].clone()
    }

    async fn sees(&self, id: &str, roles: usize) -> serde_json::Value {
        tokio::time::timeout(
            Duration::from_secs(25),
            wait::until("a direct contribution", || async {
                let status = self.status().await;
                let contribution = &status["neighbours"][id];
                (status["neighbourCount"] == 1 && contribution["roles"].as_array()?.len() == roles)
                    .then(|| contribution.clone())
            }),
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn the_network_age_seals_idle_tables_without_an_open_archive() {
    let peer = Computer(short_dir());
    peer.run(&[
        "network",
        "create",
        "--yes",
        "--max-age-seconds",
        "1",
        "--no-start",
    ])
    .await;
    let dir = peer_dir(peer.0.path());
    let mut store = Store::open(&dir).unwrap();
    let part = Part::whole_site("example.com");
    let mut record = CaptureRecord::new("https://example.com/terms", 1, "crawl-1");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = b"<h2>Cancellation</h2>";
    store
        .record_response(&part, record, Some(body), Some(body))
        .unwrap();
    store.seal().unwrap().unwrap();
    store.finish_index(&part).unwrap();
    drop(store);
    peer.run(&["peer", "start"]).await;
    tokio::time::timeout(
        Duration::from_secs(15),
        wait::until("the network's one-second deadline", || async {
            let files = &owc_store::snapshot(&dir).unwrap()[0].ranges[0];
            (files.len() == 2
                && files
                    .iter()
                    .all(|f| f.format == owc_store::RowsFormat::Arrow))
            .then_some(())
        }),
    )
    .await
    .unwrap();
    let answer = peer
        .run(&[
            "sql",
            "SELECT d.text FROM captures c JOIN dom d USING (capture_id) WHERE d.name = 'h2'",
        ])
        .await;
    assert_eq!(answer.lines().nth(1).unwrap().trim(), "Cancellation");
}

#[tokio::test]
async fn invalid_limits_on_start_withdraw_the_contribution_but_keep_local_sql_available() {
    let peer = Computer(short_dir());
    create_stopped(peer.0.path().to_str().unwrap()).await;
    let dir = peer_dir(peer.0.path());
    let limits = dir.join("contribution.json");
    fs::write(&limits, r#"{"roles":["unknown"]}"#).unwrap();
    peer.run(&["peer", "start"]).await;
    let status = peer.status().await;
    assert_eq!(status["contribution"]["roles"], serde_json::json!([]));
    assert!(status["contribution"]["cpu_millicores"].is_null());
    assert!(
        fs::read_to_string(dir.join("run/peer.log"))
            .unwrap()
            .contains("no roles enabled")
    );
    let answer = peer
        .run(&["sql", "SELECT count(*) AS n FROM captures"])
        .await;
    assert_eq!(answer.lines().nth(1).unwrap().trim(), "0");
    let stats = &peer.status().await["sql"];
    assert_eq!(stats[0]["outcome"], "success");
    assert_eq!(stats[0]["workers"], 0);
    assert_eq!(stats[0]["rows"], 1);
    assert!(!stats.to_string().contains("captures"));
    fs::write(limits, r#"{"roles":["compute:sql"]}"#).unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        wait::until("the corrected contribution", || async {
            (peer.status().await["contribution"]["roles"] == serde_json::json!(["compute:sql"]))
                .then_some(())
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn invitation_links_distinct_identities_and_exchanges_only_current_contributions() {
    let a = Computer(short_dir());
    let b = Computer(short_dir());
    a.run(&[
        "network",
        "create",
        "--yes",
        "--copies",
        "3",
        "--max-age-seconds",
        "60",
        "--offline-grace-seconds",
        "1800",
    ])
    .await;
    let first = a.status().await;
    let alice = first["peerId"].as_str().unwrap();
    assert_ne!(first["networkId"], alice);
    assert!(first["name"].is_null());
    assert_eq!(first["neighbourCount"], 0);
    assert_eq!(first["contribution"]["roles"].as_array().unwrap().len(), 5);
    assert!(first["contribution"]["inbound_bytes_per_second"].is_null());
    let ticket = a.run(&["network", "invite"]).await;
    let ticket = ticket.trim();
    assert!(!first.to_string().contains(ticket));
    let mut changed = ticket.as_bytes().to_owned();
    let i = changed.len() - 10;
    changed[i] = if changed[i] == b'a' { b'b' } else { b'a' };
    let changed = String::from_utf8(changed).unwrap();
    for invalid in [
        first["networkId"].as_str().unwrap(),
        "not-a-ticket",
        &ticket[..ticket.len() - 4],
        &changed,
    ] {
        let result = b.join(invalid, &["--yes"]).await;
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains(invalid));
        assert!(b.status().await.is_null());
    }
    assert!(!b.join(ticket, &[]).await.status.success());
    assert!(!b.command(&["join", "--yes"]).await.status.success());
    let misplaced = b.command(&["join", "--invitation=owc3notasecret"]).await;
    assert!(!misplaced.status.success());
    assert!(!String::from_utf8_lossy(&misplaced.stderr).contains("owc3notasecret"));
    assert!(!peer_dir(b.0.path()).exists());
    assert!(
        b.join(
            ticket,
            &[
                "--yes",
                "--no-start",
                "--cpu-millicores",
                "17",
                "--memory-bytes",
                "1048576",
                "--disk-bytes",
                "2097152"
            ]
        )
        .await
        .status
        .success()
    );
    assert_eq!(b.status().await["state"], "stopped");
    b.run(&["peer", "start"]).await;
    let second = b.status().await;
    let bob = second["peerId"].as_str().unwrap();
    assert_eq!(
        first["protection"],
        serde_json::json!({"copies":3,"max_age_seconds":60,"offline_grace_seconds":1800})
    );
    assert_eq!(first["protection"], second["protection"]);
    assert_ne!(alice, bob);
    assert_eq!(first["networkId"], second["networkId"]);
    assert!(!a.join(ticket, &["--yes"]).await.status.success());
    let existing = a.command(&["join"]).await;
    assert!(!existing.status.success());
    assert!(String::from_utf8_lossy(&existing.stderr).contains("a peer already exists"));
    let first = a.sees(bob, 5).await;
    assert_eq!(first["cpu_millicores"], 17);
    assert_eq!(first["memory_bytes"], 1048576);
    assert!(first["disk_bytes"].as_u64().unwrap() <= 2097152);
    b.sees(alice, 5).await;
    let folder = peer_dir(b.0.path());
    fs::write(
        folder.join("contribution.json"),
        r#"{"roles":["storage:index"],"cpu_millicores":7}"#,
    )
    .unwrap();
    let changed = a.sees(bob, 1).await;
    assert_eq!(changed["cpu_millicores"], 7);
    assert_eq!(changed, b.status().await["contribution"]);
    b.run(&["peer", "stop"]).await;
    tokio::time::timeout(
        Duration::from_secs(10),
        wait::until("disconnect", || async {
            (a.status().await["neighbourCount"] == 0).then_some(())
        }),
    )
    .await
    .unwrap();
    b.run(&["peer", "start"]).await;
    assert_eq!(b.status().await["peerId"], bob);
    a.sees(bob, 1).await;
    assert!(
        !fs::read_to_string(folder.join("run/peer.log"))
            .unwrap()
            .contains(ticket)
    );
}

#[tokio::test]
async fn a_network_without_protection_settings_needs_a_separate_collection() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    create_stopped(data).await;
    let path = peer_dir(dir.path()).join("network.json");
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    old["network"].as_object_mut().unwrap().remove("protection");
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &bytes).unwrap();
    let result = run_cli(&["--data", data, "peer", "start"]).await;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("start a separate collection"));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[tokio::test]
async fn the_creator_rejoins_after_visitors_and_the_first_invitee_leave() {
    let [alice, bob, dave, eve] = std::array::from_fn(|_| Computer(short_dir()));
    alice.run(&["network", "create", "--yes"]).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        let alice_id = alice.status().await["peerId"].as_str().unwrap().to_owned();
        for (inviter, joiner) in [(&alice, &bob), (&bob, &dave), (&dave, &eve)] {
            let ticket = inviter.run(&["network", "invite"]).await;
            assert!(joiner.join(&ticket, &["--yes"]).await.status.success());
            wait::until("the creator's contribution", || async {
                joiner.status().await["neighbours"][&alice_id]
                    .is_object()
                    .then_some(())
            })
            .await;
        }
        let bob_id = bob.status().await["peerId"].as_str().unwrap().to_owned();
        let dave_id = dave.status().await["peerId"].as_str().unwrap().to_owned();
        let eve_id = eve.status().await["peerId"].as_str().unwrap().to_owned();
        wait::until("three direct contributions", || async {
            let status = alice.status().await;
            [&bob_id, &dave_id, &eve_id]
                .iter()
                .all(|id| status["neighbours"][*id].is_object())
                .then_some(())
        })
        .await;
        let ticket = alice.run(&["network", "invite"]).await;
        for _ in 0..4 {
            let visitor = Computer(short_dir());
            assert!(visitor.join(&ticket, &["--yes"]).await.status.success());
            let id = visitor.status().await["peerId"]
                .as_str()
                .unwrap()
                .to_owned();
            wait::until("the visitor's contribution", || async {
                alice.status().await["neighbours"][&id]
                    .is_object()
                    .then_some(())
            })
            .await;
            drop(visitor);
            wait::until("the visitor to leave", || async {
                alice.status().await["neighbours"]
                    .get(&id)
                    .is_none()
                    .then_some(())
            })
            .await;
        }
        alice.run(&["peer", "stop"]).await;
        bob.run(&["peer", "stop"]).await;
        dave.sees(&eve_id, 5).await;
        alice.run(&["peer", "start"]).await;
        wait::until("a surviving contact", || async {
            let neighbours = &alice.status().await["neighbours"];
            assert!(neighbours[&bob_id].is_null());
            (neighbours[&dave_id].is_object() || neighbours[&eve_id].is_object()).then_some(())
        })
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn add_my_vps_invite_alice_remove_offline_and_recover_without_either_computer() {
    let laptop = Computer(short_dir());
    let vps = Computer(short_dir());
    let alice = Computer(short_dir());
    let recovered = Computer(short_dir());
    let files = short_dir();
    let backup = files.path().join("backup");
    let backup = backup.to_str().unwrap();
    let invitation = files.path().join("invitation");
    let invitation = invitation.to_str().unwrap();
    let created = laptop.command(&["network", "create", "--yes"]).await;
    assert!(created.status.success());
    assert!(String::from_utf8_lossy(&created.stderr).contains("cannot recover"));
    let first = laptop.status().await;
    let mine = first["fleetId"].as_str().unwrap();
    let starter = first["peerId"].as_str().unwrap();
    assert_ne!(mine, starter);
    laptop.run(&["fleet", "backup", backup]).await;
    let secret = fs::read(backup).unwrap();
    let key = owc_keys::FleetSecret::decode(&secret).unwrap().key;
    assert_eq!(mine, key.public().to_string());
    let ticket = laptop.run(&["network", "invite"]).await;
    let joined = alice.join(&ticket, &["--yes"]).await;
    assert!(joined.status.success());
    assert!(String::from_utf8_lossy(&joined.stderr).contains("cannot recover"));
    let hers = alice.status().await;
    assert_ne!(hers["fleetId"], mine);
    assert_eq!(hers["networkId"], first["networkId"]);
    assert!(
        !alice
            .command(&["fleet", "backup", backup])
            .await
            .status
            .success()
    );
    assert_eq!(fs::read(backup).unwrap(), secret);
    let unattended = laptop.command(&["fleet", "add", "example.invalid"]).await;
    assert!(!unattended.status.success());
    assert!(String::from_utf8_lossy(&unattended.stderr).contains("terminal to review"));
    laptop.run(&["fleet", "invite", invitation]).await;
    for file in [backup, invitation] {
        assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o077, 0);
    }
    let mut altered = fs::read(invitation).unwrap();
    altered[35] ^= 1;
    let damaged = String::from_utf8(altered).unwrap();
    assert!(!vps.join(&damaged, &["--yes"]).await.status.success());
    assert!(vps.status().await.is_null());
    let private = fs::read_to_string(invitation).unwrap();
    assert!(
        !vps.join(&private, &["--yes", "--fleet-secret", backup])
            .await
            .status
            .success()
    );
    assert!(vps.join(&private, &["--yes"]).await.status.success());
    let second = vps.status().await;
    let target = second["peerId"].as_str().unwrap();
    assert_ne!(target, starter);
    assert_eq!(second["fleetId"], mine);
    tokio::time::timeout(
        Duration::from_secs(25),
        wait::until("verified fleets", || async {
            let status = alice.status().await;
            (status["fleetIds"][starter] == mine
                && status["fleetIds"][target] == mine
                && laptop.status().await["fleetIds"][target] == mine)
                .then_some(())
        }),
    )
    .await
    .unwrap();
    assert!(
        !alice
            .command(&["fleet", "remove", target])
            .await
            .status
            .success()
    );
    for computer in [&laptop, &vps, &alice] {
        let data = peer_dir(computer.0.path());
        let text = [
            computer.run(&["status", "--json"]).await,
            computer.run(&["status"]).await,
            computer.run(&["logs", "--json"]).await,
            fs::read_to_string(data.join("run/peer.log")).unwrap(),
        ]
        .join("\n");
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(data.join("network.json")).unwrap()).unwrap();
        for private in [
            key.to_bytes(),
            owc_keys::FleetSecret::load(&data).unwrap().key.to_bytes(),
            owc_keys::load(&data).unwrap().to_bytes(),
            serde_json::from_value(saved["network"]["topic"].clone()).unwrap(),
        ] {
            assert!(!text.contains(&owc_store::hex(&private)));
            assert!(!text.contains(&serde_json::to_string(&private).unwrap()));
        }
        assert!(!text.contains(ticket.trim()));
        assert!(!text.contains(private.trim()));
    }
    vps.run(&["peer", "stop"]).await;
    alice.run(&["peer", "stop"]).await;
    laptop.run(&["fleet", "remove", target]).await;
    alice.run(&["peer", "start"]).await;
    tokio::time::timeout(
        Duration::from_secs(25),
        wait::until("offline removal", || async {
            (alice.status().await["removed"] == serde_json::json!([target])).then_some(())
        }),
    )
    .await
    .unwrap();
    alice.run(&["peer", "stop"]).await;
    laptop.run(&["peer", "stop"]).await;
    alice.run(&["peer", "start"]).await;
    assert_eq!(alice.status().await["removed"], serde_json::json!([target]));
    let wrong = Computer(short_dir());
    wrong.run(&["network", "create", "--yes"]).await;
    let different = wrong.run(&["network", "invite"]).await;
    let refused = recovered
        .join(&different, &["--yes", "--fleet-secret", backup])
        .await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("different network"));
    assert!(recovered.status().await.is_null());
    let fresh = alice.run(&["network", "invite"]).await;
    assert!(
        recovered
            .join(&fresh, &["--yes", "--fleet-secret", backup])
            .await
            .status
            .success()
    );
    let new = recovered.status().await;
    assert_eq!(new["fleetId"], mine);
    assert_ne!(new["peerId"], target);
    assert_ne!(new["peerId"], starter);
    recovered.sees(hers["peerId"].as_str().unwrap(), 5).await;
    tokio::time::timeout(
        Duration::from_secs(25),
        wait::until("removal after recovery", || async {
            (recovered.status().await["removed"] == serde_json::json!([target])).then_some(())
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn an_offline_invitation_can_be_reused_and_connect_later_without_repeating_setup() {
    let [laptop, alice, bob] = std::array::from_fn(|_| Computer(short_dir()));
    laptop
        .run(&["network", "create", "--yes", "--name", "Nordic news"])
        .await;
    let first = laptop.status().await;
    let ticket = laptop.run(&["network", "invite"]).await;
    laptop.run(&["peer", "stop"]).await;
    let preview = alice.join(&ticket, &["--review"]).await;
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(preview["name"], "Nordic news");
    assert_eq!(preview["action"], "network");
    assert!(preview["recommended"]["cpu_millicores"].is_number());
    assert!(
        !alice
            .join(&ticket, &["--yes", "--reviewed", "changed"])
            .await
            .status
            .success()
    );
    assert!(!peer_dir(alice.0.path()).exists());
    let joined = alice
        .join(
            &ticket,
            &[
                "--yes",
                "--reviewed",
                preview["fingerprint"].as_str().unwrap(),
            ],
        )
        .await;
    assert!(joined.status.success());
    assert!(
        alice
            .run(&["status"])
            .await
            .contains("Looking for other peers")
    );
    assert!(
        bob.join(&ticket, &["--yes", "--no-start"])
            .await
            .status
            .success()
    );
    let second = alice.status().await;
    let third = bob.status().await;
    for status in [&second, &third] {
        assert_eq!(status["networkId"], first["networkId"]);
        assert_ne!(status["fleetId"], first["fleetId"]);
        assert_ne!(status["peerId"], first["peerId"]);
    }
    assert_ne!(second["fleetId"], third["fleetId"]);
    assert_ne!(second["peerId"], third["peerId"]);
    laptop.run(&["peer", "start"]).await;
    alice.sees(first["peerId"].as_str().unwrap(), 5).await;
    assert_eq!(alice.status().await["peerId"], second["peerId"]);
}
