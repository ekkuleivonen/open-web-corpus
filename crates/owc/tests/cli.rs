#[allow(dead_code)]
mod check_page;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use owc_control::{Client, ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, peer_dir, socket_path};
use owc_store::{CaptureRecord, Segment, Store};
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
    Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(args)
        .output()
        .await
        .unwrap()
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
async fn the_program_prints_the_notices_it_carries_without_a_peer() {
    let output = run_cli(&["notices"]).await;
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    for part in [
        "This product utilizes data provided by RouteViews",
        "Copyright (c) 2026 X4B (Mathew Heard)",
        "Copyright (c) 2025 Brian Hamachek",
        "Permission is hereby granted, free of charge",
    ] {
        assert!(text.contains(part), "{part}");
    }
    let help = run_cli(&["--help"]).await;
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("owc notices")
    );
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
    assert_eq!(
        line_value(&stderr, "  Status:"),
        Some("stopped"),
        "{stderr}"
    );
    assert!(stderr.contains(&format!("owc --data {data_arg} peer start")));
    let logs = run_cli(&["--data", data_arg, "logs"]).await;
    assert!(!logs.status.success() && logs.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&logs.stderr);
    assert!(stderr.contains("peer is not running"), "{stderr}");
    assert!(stderr.contains(&format!("owc --data {data_arg} peer start")));

    let mut first = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let status = wait_for_status(&mut first, dir.path()).await;
    assert!(status.contains("no neighbours yet"), "{status}");
    assert_eq!(
        line_value(&status, "  Status:"),
        Some("running"),
        "{status}"
    );
    assert!(status.contains("Active crawls: 0"), "{status}");
    let full_status = String::from_utf8(
        run_cli(&["--data", data_arg, "status", "--full"])
            .await
            .stdout,
    )
    .unwrap();
    let peer = line_value(&full_status, "  Peer:").unwrap().to_owned();

    let logs = run_cli(&["--data", data_arg, "logs"]).await;
    assert!(logs.status.success(), "{logs:?}");
    let readable = String::from_utf8(logs.stdout).unwrap();
    let started = readable.lines().next().unwrap();
    assert!(
        started.contains(" INFO   peer started ") && started.ends_with(&format!(" peer={peer}")),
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
    assert_eq!(entries.last().unwrap()["fields"]["message"], "peer started");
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

fn store_with_failed_fetches(peer_dir: &Path) {
    let mut store = Store::open(peer_dir).unwrap();
    let segment = Segment::from_key("example.com");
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
        store.record_response(&segment, record, None, None).unwrap();
    }
    store.finish_index(&segment).unwrap();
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
    let segment = Segment::from_key("example.com");
    for (n, url) in ["https://example.com/terms", "https://example.com/privacy"]
        .into_iter()
        .enumerate()
    {
        let mut record = CaptureRecord::new(url, n as i64 + 1, "r1");
        record.http_status = Some(200);
        store
            .record_response(&segment, record, Some(b"saved"), Some(b"saved"))
            .unwrap();
        if n == 0 {
            store.seal().unwrap().unwrap();
        }
    }
    store.finish_index(&segment).unwrap();
    drop(store);
    let open = open_warc(&peer).unwrap();
    let committed = fs::metadata(&open).unwrap().len();
    let mut torn = fs::OpenOptions::new().append(true).open(&open).unwrap();
    std::io::Write::write_all(&mut torn, b"half of a record").unwrap();
    drop(torn);

    let mut running = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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

    let (text, json) = wait::until("the recovered SQL segment", || async {
        let (healthy, text, json) = doctor(data).await;
        assert!(healthy, "{text}");
        (json["sql_segments"] == 1).then_some((text, json))
    })
    .await;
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
    assert_eq!(json, serde_json::to_value(&report).unwrap());
    assert_eq!(report.captures, 2);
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
    assert!(text.contains("next: keep the data folder"), "{text}");
    assert_eq!(fs::read(&warc).unwrap(), bytes);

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
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(&mut peer, dir.path()).await;

    wait::until("the three test captures to be indexed", || async {
        let answer = run_cli(&["--data", data_arg, "sql", "SELECT count(*) FROM captures"]).await;
        (String::from_utf8_lossy(&answer.stdout)
            .lines()
            .nth(1)?
            .trim()
            == "3")
            .then_some(())
    })
    .await;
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
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
async fn a_bad_crawl_pattern_prints_the_reason_and_fixes_without_a_peer() {
    let dir = short_dir();
    let output = run_cli(&[
        "--data",
        dir.path().to_str().unwrap(),
        "crawl",
        "*books.toscrape.com/*",
    ])
    .await;
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(
        "A * in the host must be followed by a dot.\n  books.toscrape.com/*\n  *.books.toscrape.com/*"
    ));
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
            "--data",
            data_arg,
            "crawl",
            "--file",
            "p.txt",
            "--from",
            "https://example.com/",
        ],
    ] {
        let output = run_cli(&invalid).await;
        assert_eq!(
            output.status.code(),
            Some(2),
            "{invalid:?} should fail parsing"
        );
    }

    let list = dir.path().join("crawls.txt");
    fs::write(&list, "example.com/* --name news\n").unwrap();
    let refused = run_cli(&[
        "--data",
        data_arg,
        "crawl",
        "--file",
        list.to_str().unwrap(),
    ])
    .await;
    assert!(!refused.status.success());
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(stderr.contains("--limit or --from"), "{stderr}");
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
    let status = String::from_utf8(status.stdout).unwrap();
    assert_eq!(
        line_value(&status, "  Status:"),
        Some("running"),
        "{status}"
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
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
    let long = deep.to_str().unwrap();
    let refused = run_cli(&["--data", long, "network", "create", "--yes"]).await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--data"));
    assert!(!owc_control::peer_dir(&deep).exists());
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
    assert!(String::from_utf8_lossy(&stopped.stderr).starts_with("My collection · "));
    let created_out = String::from_utf8(created.stdout).unwrap();
    let created_json: serde_json::Value = serde_json::from_slice(
        &run_cli(&["--data", data_arg, "status", "--json"])
            .await
            .stdout,
    )
    .unwrap();
    let created_peer = created_json["peer"]["peerId"].as_str().unwrap().to_owned();
    assert!(created_out.contains(&created_peer[..12]), "{created_out}");
    assert!(!created_out.contains(&created_peer), "{created_out}");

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
    let refused = String::from_utf8_lossy(&again.stderr);
    assert!(refused.contains("peer is in My collection"), "{refused}");
    assert!(!refused.contains("--replace"), "{refused}");
    assert!(
        refused.contains("owc peer start") && refused.contains("--data"),
        "{refused}"
    );

    let mut peer = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = wait_for_status(&mut peer, dir.path()).await;
    assert!(status.starts_with("My collection · "), "{status}");
    assert!(status.lines().next().unwrap().ends_with(" on the board"));
    assert_eq!(line_value(&status, "  Peer:"), Some(&created_peer[..12]));
    let full_status = String::from_utf8(
        run_cli(&["--data", data_arg, "status", "--full"])
            .await
            .stdout,
    )
    .unwrap();
    assert_eq!(
        line_value(&full_status, "  Peer:"),
        Some(created_peer.as_str())
    );

    let replaced = run_cli(&[
        "--data",
        data_arg,
        "network",
        "create",
        "--yes",
        "--replace",
        "--name",
        "Other collection",
        "--no-start",
    ])
    .await;
    assert!(replaced.status.success(), "{replaced:?}");
    assert!(peer.wait().await.unwrap().success());
    let stopped = run_cli(&["--data", data_arg, "status"]).await;
    assert!(String::from_utf8_lossy(&stopped.stderr).starts_with("Other collection · "));
    let replaced_json: serde_json::Value = serde_json::from_slice(
        &run_cli(&["--data", data_arg, "status", "--json"])
            .await
            .stdout,
    )
    .unwrap();
    let replaced_peer = replaced_json["peer"]["peerId"].as_str().unwrap();
    assert_ne!(replaced_peer, created_peer.as_str());
    assert!(
        String::from_utf8(replaced.stdout)
            .unwrap()
            .contains(&replaced_peer[..12])
    );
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
async fn an_older_or_damaged_collection_is_set_aside_and_never_adopted() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    let old = dir.path().join("networks/old");
    fs::create_dir_all(&old).unwrap();
    let evidence = old.join("a.warc.gz");
    fs::write(&evidence, b"keep").unwrap();
    let status = run_cli(&["--data", data, "status", "--json"]).await;
    assert!(status.status.success(), "{status:?}");
    let create = ["--data", data, "network", "create", "--yes", "--no-start"];
    let result = run_cli(&create).await;
    assert!(result.status.success(), "{result:?}");
    let kept = dir.path().join("older-data/networks/old/a.warc.gz");
    assert_eq!(fs::read(&kept).unwrap(), b"keep");
    assert!(!evidence.exists());
    assert!(peer_dir(dir.path()).join("peer.key").exists());
    let told = String::from_utf8_lossy(&result.stderr);
    assert!(
        told.contains(&dir.path().join("older-data").display().to_string()),
        "{told}"
    );

    fs::write(peer_dir(dir.path()).join("network.json"), b"damaged").unwrap();
    assert!(run_cli(&create).await.status.success());
    assert!(dir.path().join("older-data-2/peer/peer.key").exists());
    assert_eq!(fs::read(&kept).unwrap(), b"keep");
}

struct Computer(tempfile::TempDir);

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::process::Command::new(owc_bin())
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
            .stdin(Stdio::null())
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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

    async fn sees(&self, id: &str, cpu: Option<u64>) -> serde_json::Value {
        tokio::time::timeout(
            Duration::from_secs(25),
            wait::until("a direct contribution", || async {
                let status = self.status().await;
                let contribution = &status["neighbours"][id];
                (status["neighbourCount"] == 1
                    && contribution.is_object()
                    && cpu.is_none_or(|n| contribution["cpu_millicores"] == n))
                .then(|| contribution.clone())
            }),
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn the_release_age_seals_idle_tables_without_an_open_chunk() {
    let peer = Computer(short_dir());
    peer.run(&["network", "create", "--yes", "--no-start"])
        .await;
    let dir = peer_dir(peer.0.path());
    let mut store = Store::open(&dir).unwrap();
    let segment = Segment::from_key("example.com");
    let mut record = CaptureRecord::new("https://example.com/terms", 1, "crawl-1");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = b"<h2>Cancellation</h2>";
    store
        .record_response(&segment, record, Some(body), Some(body))
        .unwrap();
    store.seal().unwrap().unwrap();
    store.finish_index(&segment).unwrap();
    drop(store);
    let output = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SETTINGS", r#"{"max_age_seconds":1}"#)
        .arg("--data")
        .arg(peer.0.path())
        .args(["peer", "start"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    tokio::time::timeout(
        Duration::from_secs(15),
        wait::until("the one-second deadline", || async {
            let files = &owc_store::snapshot(&dir).unwrap()[0].ranges[0];
            (files.len() == 3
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
async fn a_complete_peer_reports_the_memory_it_can_offer_to_fetch_now() {
    let peer = Computer(short_dir());
    peer.run(&["network", "create", "--yes", "--memory-bytes", "536870912"])
        .await;
    let folder = peer_dir(peer.0.path());
    wait::complete(&folder).await;
    let status = peer.status().await;
    assert_eq!(status["complete"], true);
    assert_eq!(
        status["fetchMemory"],
        serde_json::json!({
            "neededBytes": 768 << 20,
            "availableBytes": 512 << 20,
            "enough": false
        })
    );
    let text = peer.run(&["status"]).await;
    assert!(line_value(&text, "  Complete:").unwrap().starts_with("yes"));
    assert_eq!(
        line_value(&text, "  Fetching:"),
        Some("waiting for memory (768 MiB needed, 512 MiB offered)")
    );

    let path = folder.join("contribution.json");
    let mut limits: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    limits["memory_bytes"] = (768 << 20).into();
    let next = folder.join("next.json");
    fs::write(&next, limits.to_string()).unwrap();
    fs::rename(next, path).unwrap();
    let status = peer.status().await;
    assert_eq!(status["fetchMemory"]["enough"], true);
    assert_eq!(status["fetchMemory"]["availableBytes"], 768 << 20);
    let text = peer.run(&["status"]).await;
    assert_eq!(
        line_value(&text, "  Fetching:"),
        Some("enough memory (768 MiB needed, 768 MiB offered)")
    );
}

#[tokio::test]
async fn contribution_flags_must_be_positive() {
    for flag in ["--cpu-millicores", "--memory-bytes", "--disk-bytes"] {
        let dir = short_dir();
        let data = dir.path().to_str().unwrap();
        for [command, option] in [["network", "create"], ["join", "--stdin"]] {
            let output = run_cli(&[
                "--data",
                data,
                command,
                option,
                "--yes",
                "--no-start",
                flag,
                "0",
            ])
            .await;
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success() && error.contains(flag),
                "{output:?}"
            );
        }
        assert!(!peer_dir(dir.path()).exists());
    }
}

#[tokio::test]
async fn broken_contributions_stop_the_peer_and_prevent_restart() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    create_stopped(data).await;
    let folder = peer_dir(dir.path());
    let path = folder.join("contribution.json");
    for (contents, expected) in [
        (Some("{"), "invalid contribution"),
        (Some(r#"{"cpu_millicores":0}"#), "cpu_millicores"),
        (Some(r#"{"memory_bytes":0}"#), "memory_bytes"),
        (None, "cannot read"),
    ] {
        let mut peer = Command::new(owc_bin())
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .args(["--data", data, "peer", "run"])
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        wait_for_status(&mut peer, dir.path()).await;
        if let Some(contents) = contents {
            fs::write(&path, contents).unwrap();
        } else {
            fs::create_dir(&path).unwrap();
        }
        let stopped = tokio::time::timeout(Duration::from_secs(10), peer.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(!socket_path(&folder).exists());
        let restart = run_cli(&["--data", data, "peer", "start"]).await;
        for output in [stopped, restart] {
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success()
                    && error.contains("contribution.json")
                    && error.contains(expected),
                "{output:?}"
            );
        }
        if contents.is_some() {
            fs::remove_file(&path).unwrap();
        } else {
            fs::remove_dir(&path).unwrap();
        }
    }
}

#[tokio::test]
async fn a_network_can_be_renamed_with_an_invitation_until_someone_joins() {
    let a = Computer(short_dir());
    let b = Computer(short_dir());
    a.run(&["network", "create", "--yes", "--name=My corpus"])
        .await;
    let before = a.status().await;
    let invalid = a.command(&["network", "invite", "--name= "]).await;
    assert!(!invalid.status.success());
    let ticket = a.run(&["network", "invite", "--name=Nordic news"]).await;
    a.run(&["peer", "stop"]).await;
    a.run(&["peer", "start"]).await;
    let after = a.status().await;
    assert_eq!(after["name"], "Nordic news");
    for same in ["networkId", "peerId"] {
        assert_eq!(after[same], before[same]);
    }
    assert!(b.join(ticket.trim(), &["--yes"]).await.status.success());
    assert_eq!(b.status().await["name"], "Nordic news");
    wait::until("the inviter to meet the new peer", || async {
        (a.status().await["neighbourCount"] == 1).then_some(())
    })
    .await;
    b.run(&["peer", "stop"]).await;
    a.run(&["peer", "stop"]).await;
    a.run(&["peer", "start"]).await;
    b.run(&["peer", "start"]).await;
    for computer in [&a, &b] {
        let refused = computer
            .command(&["network", "invite", "--name=Other"])
            .await;
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("Someone has joined"));
        assert_eq!(computer.status().await["name"], "Nordic news");
        computer
            .run(&["network", "invite", "--name=Nordic news"])
            .await;
    }
}

#[tokio::test]
async fn invitation_links_distinct_identities_and_exchanges_only_current_contributions() {
    let a = Computer(short_dir());
    let b = Computer(short_dir());
    a.run(&["network", "create", "--yes"]).await;
    let first = a.status().await;
    let alice = first["peerId"].as_str().unwrap();
    assert_ne!(first["networkId"], alice);
    assert!(first["name"].is_null());
    assert_eq!(first["neighbourCount"], 0);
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
    assert_ne!(alice, bob);
    assert_eq!(first["networkId"], second["networkId"]);
    let existing = a.join(ticket, &["--yes", "--replace"]).await;
    assert!(!existing.status.success());
    assert!(String::from_utf8_lossy(&existing.stderr).contains("already in"));
    let first = a.sees(bob, None).await;
    assert_eq!(first["cpu_millicores"], 17);
    assert_eq!(first["memory_bytes"], 1048576);
    assert!(first["disk_bytes"].as_u64().unwrap() <= 2097152);
    b.sees(alice, None).await;
    let folder = peer_dir(b.0.path());
    fs::write(folder.join("contribution.json"), r#"{"cpu_millicores":7}"#).unwrap();
    let changed = a.sees(bob, Some(7)).await;
    assert_eq!(changed["cpu_millicores"], 7);
    let board: serde_json::Value =
        serde_json::from_str(&a.run(&["board", "--json"]).await).unwrap();
    let report = board["board"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["peerId"] == bob)
        .unwrap();
    assert_eq!(changed["disk_bytes"], report["storageOffered"]);
    assert_eq!(changed["cpu_millicores"], report["cpuMillicores"]);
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
    a.sees(bob, Some(7)).await;
    assert!(
        !fs::read_to_string(folder.join("run/peer.log"))
            .unwrap()
            .contains(ticket)
    );
}

#[tokio::test]
async fn setup_persists_storage_contribution_and_status_matches_board() {
    let a = Computer(short_dir());
    let b = Computer(short_dir());
    a.run(&["network", "create", "--yes"]).await;
    let saved_a: serde_json::Value =
        serde_json::from_slice(&fs::read(peer_dir(a.0.path()).join("contribution.json")).unwrap())
            .unwrap();
    let disk_a = saved_a["disk_bytes"].as_u64().unwrap();
    assert!(disk_a > 0);
    if disk_a >= 1 << 30 {
        assert_eq!(disk_a % (1 << 30), 0);
    }
    let status_a = a.status().await;
    let alice = status_a["peerId"].as_str().unwrap();
    assert_eq!(status_a["contribution"]["disk_bytes"], disk_a);
    let board_a: serde_json::Value =
        serde_json::from_str(&a.run(&["board", "--json"]).await).unwrap();
    let report_a = board_a["board"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["peerId"] == alice)
        .unwrap();
    assert_eq!(report_a["storageOffered"], disk_a);

    let ticket = a.run(&["network", "invite"]).await;
    assert!(b.join(ticket.trim(), &["--yes"]).await.status.success());
    let saved_b: serde_json::Value =
        serde_json::from_slice(&fs::read(peer_dir(b.0.path()).join("contribution.json")).unwrap())
            .unwrap();
    let disk_b = saved_b["disk_bytes"].as_u64().unwrap();
    assert!(disk_b > 0);
    if disk_b >= 1 << 30 {
        assert_eq!(disk_b % (1 << 30), 0);
    }
    let status_b = b.status().await;
    let bob = status_b["peerId"].as_str().unwrap();
    assert_eq!(status_b["contribution"]["disk_bytes"], disk_b);
    let seen_by_a = a.sees(bob, None).await;
    assert_eq!(seen_by_a["disk_bytes"], disk_b);
    let board_a: serde_json::Value =
        serde_json::from_str(&a.run(&["board", "--json"]).await).unwrap();
    let report_b = board_a["board"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["peerId"] == bob)
        .unwrap();
    assert_eq!(report_b["storageOffered"], disk_b);
}

#[tokio::test]
async fn reviewed_setup_persists_exact_reviewed_storage_and_rejects_excess_or_missing() {
    let a = Computer(short_dir());
    let review = a
        .command(&["network", "create", "--review", "--name", "Reviewed net"])
        .await;
    assert!(review.status.success());
    let preview: serde_json::Value = serde_json::from_slice(&review.stdout).unwrap();
    let fingerprint = preview["fingerprint"].as_str().unwrap();
    let recommended = preview["recommended"]["disk_bytes"].as_u64().unwrap();
    let too_high = (recommended + (1 << 30)).to_string();

    let missing = a
        .command(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--name",
            "Reviewed net",
            "--reviewed",
            fingerprint,
        ])
        .await;
    assert!(!missing.status.success());
    assert!(!peer_dir(a.0.path()).exists());

    let excessive = a
        .command(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--name",
            "Reviewed net",
            "--reviewed",
            fingerprint,
            "--disk-bytes",
            &too_high,
        ])
        .await;
    assert!(!excessive.status.success());
    assert!(
        String::from_utf8_lossy(&excessive.stderr).contains("review"),
        "{excessive:?}"
    );
    assert!(!peer_dir(a.0.path()).exists());

    let cli_excessive = a
        .command(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--name",
            "Reviewed net",
            "--disk-bytes",
            &too_high,
        ])
        .await;
    assert!(!cli_excessive.status.success());
    assert!(!peer_dir(a.0.path()).exists());

    let reviewed_storage = if recommended >= 2 << 30 {
        recommended - (1 << 30)
    } else {
        (recommended / 2).max(1)
    };
    let reviewed_arg = reviewed_storage.to_string();
    let created = a
        .command(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--name",
            "Reviewed net",
            "--reviewed",
            fingerprint,
            "--disk-bytes",
            &reviewed_arg,
        ])
        .await;
    assert!(created.status.success(), "{created:?}");
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(peer_dir(a.0.path()).join("contribution.json")).unwrap())
            .unwrap();
    assert_eq!(saved["disk_bytes"], reviewed_storage);
}

#[tokio::test]
async fn a_peer_from_0_1_29_starts_with_the_release_settings() {
    let peer = Computer(short_dir());
    peer.run(&["network", "create", "--yes", "--no-start"])
        .await;
    let path = peer_dir(peer.0.path()).join("network.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(saved["network"].get("protection").is_none());
    saved["network"]["protection"] =
        serde_json::json!({"max_age_seconds": 5, "site_requests_per_second": 2});
    fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    peer.run(&["peer", "start"]).await;
    let status = peer.status().await;
    assert_eq!(status["peerId"], saved["peer"]);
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
        dave.sees(&eve_id, None).await;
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
    assert!(String::from_utf8_lossy(&created.stdout).contains("No other peers yet."));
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
    assert!(String::from_utf8_lossy(&joined.stdout).contains("Connected to 1 other peer."));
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
    recovered.sees(hers["peerId"].as_str().unwrap(), None).await;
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
    let reviewed_disk = preview["recommended"]["disk_bytes"]
        .as_u64()
        .unwrap()
        .to_string();
    let joined = alice
        .join(
            &ticket,
            &[
                "--yes",
                "--reviewed",
                preview["fingerprint"].as_str().unwrap(),
                "--disk-bytes",
                &reviewed_disk,
            ],
        )
        .await;
    assert!(joined.status.success());
    assert!(
        alice
            .run(&["status"])
            .await
            .contains("None of the contacts in your invitation has answered")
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
    alice.sees(first["peerId"].as_str().unwrap(), None).await;
    assert_eq!(alice.status().await["peerId"], second["peerId"]);
}

#[tokio::test]
async fn a_newer_invitation_adds_its_contacts_and_changes_nothing_else() {
    let [laptop, alice, bob] = std::array::from_fn(|_| Computer(short_dir()));
    laptop.run(&["network", "create", "--yes"]).await;
    let ticket = laptop.run(&["network", "invite"]).await;
    laptop.run(&["peer", "stop"]).await;
    let joins = [&alice, &bob].map(|computer| computer.join(&ticket, &["--yes"]));
    for joined in futures::future::join_all(joins).await {
        assert!(joined.status.success());
        let printed = String::from_utf8(joined.stdout).unwrap();
        assert!(printed.contains("None of the contacts in your invitation has answered"));
    }
    let before = alice.status().await;
    let id = bob.status().await["peerId"].as_str().unwrap().to_owned();
    let newer = bob.run(&["network", "invite"]).await;
    let folder = tempfile::tempdir().unwrap();
    let private = folder.path().join("fleet.invitation");
    let private = private.to_str().unwrap();
    bob.run(&["fleet", "invite", private]).await;
    let other_fleet = fs::read_to_string(private).unwrap();
    for (ticket, arguments, reason) in [
        (&other_fleet, vec!["--yes"], "another fleet"),
        (&newer, vec!["--yes", "--replace"], "only adds contacts"),
        (&newer, vec!["--yes", "--reviewed", "changed"], "changed"),
        (&newer, vec![], "terminal"),
    ] {
        let refused = alice.join(ticket, &arguments).await;
        assert!(!refused.status.success());
        let error = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(error.contains(reason), "{error}");
    }
    let review = alice.join(&newer, &["--review"]).await;
    let review: serde_json::Value = serde_json::from_slice(&review.stdout).unwrap();
    assert_eq!(review["action"], "contacts");
    assert!(
        alice.status().await["neighbours"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    let own = alice.run(&["network", "invite"]).await;
    let fingerprint = review["fingerprint"].as_str().unwrap();
    let added = alice
        .join(&newer, &["--yes", "--reviewed", fingerprint])
        .await;
    assert_eq!(
        String::from_utf8(added.stdout).unwrap().trim(),
        before["peerId"].as_str().unwrap()
    );
    alice.sees(&id, None).await;
    let folder = peer_dir(alice.0.path());
    let pid = async || {
        let client = Client::connect(&folder).await.unwrap();
        client.status().await.unwrap().pid
    };
    let running = pid().await;
    for repeated in [&newer, &own, &ticket] {
        let same = alice.join(repeated, &["--yes"]).await;
        assert!(same.status.success(), "{same:?}");
        let printed = String::from_utf8(same.stdout).unwrap();
        assert!(printed.contains("already has the contacts"), "{printed}");
        assert_eq!(pid().await, running);
    }
    let after = alice.status().await;
    for unchanged in ["peerId", "fleetId", "networkId"] {
        assert_eq!(after[unchanged], before[unchanged]);
    }
    assert_eq!(
        (&before["contacts"], &after["contacts"]),
        (&1.into(), &2.into())
    );
}

#[tokio::test]
async fn newer_invitations_added_at_the_same_time_all_count() {
    let [laptop, alice, bob, carol, dave] = std::array::from_fn(|_| Computer(short_dir()));
    laptop.run(&["network", "create", "--yes"]).await;
    let ticket = laptop.run(&["network", "invite"]).await;
    let mut newer = Vec::new();
    for computer in [&bob, &carol, &dave] {
        assert!(computer.join(&ticket, &["--yes"]).await.status.success());
        newer.push(computer.run(&["network", "invite"]).await);
    }
    let joined = alice.join(&ticket, &["--yes", "--no-start"]).await;
    assert!(joined.status.success());
    let joins = newer
        .iter()
        .map(|ticket| alice.join(ticket, &["--yes", "--no-start"]));
    for added in futures::future::join_all(joins).await {
        assert!(added.status.success(), "{added:?}");
    }
    let saved = fs::read(peer_dir(alice.0.path()).join("network.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    let network = &saved["network"];
    let contacts = network["contacts"].as_array().unwrap().iter();
    let id_only = "endpoint".len() + 55;
    let with_address = contacts
        .chain([&network["bootstrap"]])
        .filter(|ticket| ticket.as_str().unwrap().len() > id_only);
    assert_eq!(with_address.count(), 4, "{network}");
}

#[tokio::test]
async fn fleet_invite_stdout_requires_expected_peer_non_tty_and_active_membership() {
    let help = run_cli(&["fleet", "invite", "--help"]).await;
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(!help_text.contains("--stdout"), "{help_text}");
    assert!(!help_text.contains("--expected-peer"), "{help_text}");

    let [laptop, desktop] = std::array::from_fn(|_| Computer(short_dir()));
    laptop
        .run(&["network", "create", "--yes", "--name", "Nordic news"])
        .await;
    let first = laptop.status().await;
    let starter = first["peerId"].as_str().unwrap().to_owned();
    let fleet_id = first["fleetId"].as_str().unwrap().to_owned();
    let network_id = first["networkId"].as_str().unwrap().to_owned();

    let missing_expected = laptop.command(&["fleet", "invite", "--stdout"]).await;
    assert!(!missing_expected.status.success());
    assert!(missing_expected.stdout.is_empty());

    let wrong_expected = laptop
        .command(&["fleet", "invite", "--stdout", "--expected-peer", "wrong"])
        .await;
    assert!(!wrong_expected.status.success());
    assert!(wrong_expected.stdout.is_empty());

    let conflict = laptop
        .command(&[
            "fleet",
            "invite",
            "--stdout",
            "--expected-peer",
            &starter,
            "unused.invitation",
        ])
        .await;
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());

    let pty_check = Command::new("python3")
        .args([
            "-c",
            "import os, pty, select, subprocess, sys\nm, s = pty.openpty()\np = subprocess.Popen(sys.argv[1:], stdout=s, stderr=subprocess.PIPE)\nos.close(s)\nout = bytearray()\nwhile True:\n    r, _, _ = select.select([m], [], [], 0.2)\n    if r:\n        try:\n            chunk = os.read(m, 4096)\n            if not chunk: break\n            out.extend(chunk)\n        except OSError:\n            break\n    elif p.poll() is not None:\n        break\nos.close(m)\nerr = p.stderr.read()\np.wait()\nsys.stdout.buffer.write(out)\nsys.stderr.buffer.write(err)\nsys.exit(p.returncode)\n",
            owc_bin(),
            "--data",
            laptop.0.path().to_str().unwrap(),
            "fleet",
            "invite",
            "--stdout",
            "--expected-peer",
            &starter,
        ])
        .output()
        .await
        .unwrap();
    assert!(!pty_check.status.success());
    assert!(!String::from_utf8_lossy(&pty_check.stdout).contains("owc3"));
    assert!(
        String::from_utf8_lossy(&pty_check.stderr).contains("terminal"),
        "{}",
        String::from_utf8_lossy(&pty_check.stderr)
    );

    let piped = laptop
        .command(&["fleet", "invite", "--stdout", "--expected-peer", &starter])
        .await;
    assert!(
        piped.status.success(),
        "{}",
        String::from_utf8_lossy(&piped.stderr)
    );
    let ticket = String::from_utf8(piped.stdout).unwrap();
    let trimmed = ticket.trim();
    assert!(trimmed.starts_with("owc3"), "{trimmed}");

    let joined = desktop.join(trimmed, &["--yes"]).await;
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let second = desktop.status().await;
    let desktop_id = second["peerId"].as_str().unwrap().to_owned();
    assert_eq!(second["networkId"], network_id);
    assert_eq!(second["fleetId"], fleet_id);
    assert_ne!(desktop_id, starter);

    tokio::time::timeout(
        Duration::from_secs(25),
        wait::until("fleet membership synced", || async {
            (laptop.status().await["fleetIds"][&desktop_id] == fleet_id
                && desktop.status().await["fleetIds"][&starter] == fleet_id)
                .then_some(())
        }),
    )
    .await
    .unwrap();

    for computer in [&laptop, &desktop] {
        let data = peer_dir(computer.0.path());
        let text = [
            computer.run(&["logs", "--json"]).await,
            fs::read_to_string(data.join("run/peer.log")).unwrap(),
        ]
        .join("\n");
        assert!(!text.contains(trimmed));
    }

    let own = desktop.command(&["fleet", "remove", &desktop_id]).await;
    assert!(!own.status.success());
    assert!(peer_dir(desktop.0.path()).exists());
    desktop.run(&["peer", "stop"]).await;
    laptop.run(&["fleet", "remove", &desktop_id]).await;
    laptop.run(&["peer", "stop"]).await;
    fs::copy(
        peer_dir(laptop.0.path()).join("fleets.sqlite"),
        peer_dir(desktop.0.path()).join("fleets.sqlite"),
    )
    .unwrap();
    desktop.run(&["peer", "start"]).await;
    assert_eq!(
        desktop.status().await["removed"],
        serde_json::json!([&desktop_id])
    );

    let refused = desktop.command(&["network", "invite"]).await;
    assert!(!refused.status.success() && refused.stdout.is_empty());
    let error = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(error.contains("Not a current member"), "{error}");

    let removed_stdout = desktop
        .command(&[
            "fleet",
            "invite",
            "--stdout",
            "--expected-peer",
            &desktop_id,
        ])
        .await;
    assert!(!removed_stdout.status.success());
    assert!(removed_stdout.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&removed_stdout.stderr).contains("Not a current member"),
        "{}",
        String::from_utf8_lossy(&removed_stdout.stderr)
    );
}

#[tokio::test]
async fn replace_with_excessive_storage_keeps_existing_peer_intact() {
    let computer = Computer(short_dir());
    computer
        .run(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--name",
            "Existing",
        ])
        .await;
    let before = fs::read(peer_dir(computer.0.path()).join("network.json")).unwrap();
    let refused = computer
        .command(&[
            "network",
            "create",
            "--yes",
            "--no-start",
            "--replace",
            "--disk-bytes",
            &u64::MAX.to_string(),
        ])
        .await;
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("storage limit exceeds the recommended contribution")
    );
    assert!(peer_dir(computer.0.path()).exists());
    assert_eq!(
        fs::read(peer_dir(computer.0.path()).join("network.json")).unwrap(),
        before
    );
}

#[tokio::test]
async fn cli_readability_status_board_and_no_ansi_on_pipes_and_no_color() {
    let computer = Computer(short_dir());
    let data = computer.0.path().to_str().unwrap();

    let created = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("NO_COLOR", "1")
        .args([
            "--data",
            data,
            "network",
            "create",
            "--yes",
            "--name",
            "Nordic news",
        ])
        .output()
        .await
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let created_out = String::from_utf8(created.stdout).unwrap();
    let created_err = String::from_utf8(created.stderr).unwrap();
    assert!(!created_out.contains("\x1b["), "{created_out:?}");
    assert!(!created_err.contains("\x1b["), "{created_err:?}");

    let status_json = computer.status().await;
    let full_network = status_json["networkId"].as_str().unwrap();
    let full_fleet = status_json["fleetId"].as_str().unwrap();
    let full_peer = status_json["peerId"].as_str().unwrap();

    assert!(!created_out.contains(full_network), "{created_out}");
    assert!(!created_out.contains(full_peer), "{created_out}");
    assert!(created_out.contains(&full_peer[..12]), "{created_out}");

    let status = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("NO_COLOR", "1")
        .args(["--data", data, "status"])
        .output()
        .await
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let status_out = String::from_utf8(status.stdout).unwrap();
    assert!(!status_out.contains("\x1b["), "{status_out:?}");
    assert!(!status_out.contains('{'), "{status_out}");
    assert!(!status_out.contains(full_peer), "{status_out}");
    assert!(status_out.contains(&full_peer[..12]), "{status_out}");

    let status_full = computer.command(&["status", "--full"]).await;
    assert!(status_full.status.success(), "{status_full:?}");
    let status_full_out = String::from_utf8(status_full.stdout).unwrap();
    assert!(!status_full_out.contains("\x1b["), "{status_full_out:?}");
    assert!(status_full_out.contains(full_network), "{status_full_out}");
    assert!(status_full_out.contains(full_fleet), "{status_full_out}");
    assert!(status_full_out.contains(full_peer), "{status_full_out}");

    let board = Command::new(owc_bin())
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("NO_COLOR", "1")
        .args(["--data", data, "board"])
        .output()
        .await
        .unwrap();
    assert!(board.status.success(), "{board:?}");
    let board_out = String::from_utf8(board.stdout).unwrap();
    assert!(!board_out.contains("\x1b["), "{board_out:?}");
    assert!(!board_out.contains(full_peer), "{board_out}");
    assert!(board_out.contains(&full_peer[..12]), "{board_out}");
    assert!(board_out.contains('*'), "{board_out}");

    let board_full = computer.command(&["board", "--full"]).await;
    assert!(board_full.status.success(), "{board_full:?}");
    let board_full_out = String::from_utf8(board_full.stdout).unwrap();
    assert!(!board_full_out.contains("\x1b["), "{board_full_out:?}");
    assert!(board_full_out.contains(full_peer), "{board_full_out}");

    let board_all = computer.command(&["board", "--all"]).await;
    assert!(board_all.status.success(), "{board_all:?}");

    let board_json: serde_json::Value =
        serde_json::from_str(&computer.run(&["board", "--json"]).await).unwrap();
    assert_eq!(board_json["version"], 1);
    assert_eq!(board_json["board"][0]["peerId"], full_peer);

    computer.run(&["peer", "stop"]).await;
    let stopped = computer.command(&["status"]).await;
    assert!(!stopped.status.success());
    assert!(stopped.stdout.is_empty());
    let stopped_err = String::from_utf8(stopped.stderr).unwrap();
    assert!(!stopped_err.contains("\x1b["), "{stopped_err:?}");
    assert!(stopped_err.starts_with("Nordic news · "), "{stopped_err}");
    assert!(stopped_err.contains("stopped"), "{stopped_err}");
    assert!(
        stopped_err.contains(&format!("owc --data {data} peer start")),
        "{stopped_err}"
    );
}

#[tokio::test]
async fn cli_setup_non_tty_invalid_paste_and_no_secret_leak() {
    let empty = Computer(short_dir());
    let no_tty_create = empty.command(&["network", "create"]).await;
    assert!(!no_tty_create.status.success());
    let err = String::from_utf8_lossy(&no_tty_create.stderr);
    assert!(err.contains("--yes"), "{err}");
    assert!(!peer_dir(empty.0.path()).exists());

    let no_tty_join = empty.command(&["join"]).await;
    assert!(!no_tty_join.status.success());
    let err = String::from_utf8_lossy(&no_tty_join.stderr);
    assert!(err.contains("--yes") && err.contains("--stdin"), "{err}");
    assert!(!peer_dir(empty.0.path()).exists());

    let bad_secret = "owc3invalidsecretpayloadshouldneverecho";
    let bad_join = empty.join(bad_secret, &["--yes"]).await;
    assert!(!bad_join.status.success());
    let bad_out = String::from_utf8_lossy(&bad_join.stdout);
    let bad_err = String::from_utf8_lossy(&bad_join.stderr);
    assert!(!bad_out.contains("Invitation read"), "{bad_out}");
    assert!(!bad_err.contains("Invitation read"), "{bad_err}");
    assert!(!bad_out.contains(bad_secret), "{bad_out}");
    assert!(!bad_err.contains(bad_secret), "{bad_err}");
    assert!(!peer_dir(empty.0.path()).exists());

    let host = Computer(short_dir());
    host.run(&["network", "create", "--yes", "--name", "Alpha"])
        .await;
    let net_ticket = host.run(&["network", "invite"]).await;

    let guest = Computer(short_dir());
    let joined = guest.join(&net_ticket, &["--yes"]).await;
    assert!(joined.status.success(), "{joined:?}");
    let join_err = String::from_utf8_lossy(&joined.stderr);
    assert!(join_err.contains("✓ Invitation read"), "{join_err}");

    let files = short_dir();
    let fleet_inv_path = files.path().join("fleet.invitation");
    host.run(&["fleet", "invite", fleet_inv_path.to_str().unwrap()])
        .await;
    let fleet_ticket = fs::read_to_string(&fleet_inv_path).unwrap();

    let second = Computer(short_dir());
    let fleet_joined = second.join(&fleet_ticket, &["--yes"]).await;
    assert!(fleet_joined.status.success(), "{fleet_joined:?}");
    let fleet_err = String::from_utf8_lossy(&fleet_joined.stderr);
    assert!(fleet_err.contains("✓ Invitation read"), "{fleet_err}");
    assert!(fleet_err.contains("Delete both copies"), "{fleet_err}");

    for computer in [&host, &guest, &second] {
        let dir = peer_dir(computer.0.path());
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("network.json")).unwrap()).unwrap();
        let combined = [
            computer.run(&["status"]).await,
            computer.run(&["status", "--full"]).await,
            computer.run(&["board"]).await,
            computer.run(&["board", "--full"]).await,
            fs::read_to_string(dir.join("run/peer.log")).unwrap(),
        ]
        .join("\n");
        for private in [
            owc_keys::FleetSecret::load(&dir).unwrap().key.to_bytes(),
            owc_keys::load(&dir).unwrap().to_bytes(),
            serde_json::from_value(saved["network"]["topic"].clone()).unwrap(),
        ] {
            assert!(!combined.contains(&owc_store::hex(&private)));
            assert!(!combined.contains(&serde_json::to_string(&private).unwrap()));
        }
        assert!(!combined.contains(net_ticket.trim()));
        assert!(!combined.contains(fleet_ticket.trim()));
    }
}

#[tokio::test]
async fn cli_interactive_pty_wrapping_selectable_menu_and_warning_order() {
    let dir_create = short_dir();
    let dir_join = short_dir();
    let dir_bad = short_dir();
    let inv_file = dir_join.path().join("net.invitation");
    let script = r#"
import fcntl, os, pty, re, select, struct, subprocess, sys, termios, time

owc, check_page, dir_create, dir_join, dir_bad, inv_file = sys.argv[1:]
ansi_re = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]")
sgr_color_re = re.compile(rb"\x1b\[[0-9;]*m")

def run_pty(args, cols, steps, stdin_path=None, no_color=True):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, cols, 0, 0))
    env = os.environ.copy()
    env["OWC_TEST_CHECK_PAGES"] = check_page
    env["OWC_DIRECT_ONLY"] = "1"
    if no_color:
        env["NO_COLOR"] = "1"
    else:
        env.pop("NO_COLOR", None)
    def preexec():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    stdin_file = open(stdin_path, "rb") if stdin_path else None
    try:
        proc = subprocess.Popen(
            [owc] + args,
            stdin=stdin_file if stdin_file else slave,
            stdout=slave,
            stderr=slave,
            env=env,
            preexec_fn=preexec,
            close_fds=True,
        )
    finally:
        os.close(slave)
        if stdin_file:
            stdin_file.close()
    buf = b""
    step_idx = 0
    deadline = time.time() + 25
    while time.time() < deadline:
        r, _, _ = select.select([master], [], [], 0.1)
        if r:
            try:
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                buf += chunk
            except OSError:
                break
        if step_idx < len(steps):
            marker, payload = steps[step_idx]
            if marker in ansi_re.sub(b"", buf):
                time.sleep(0.05)
                os.write(master, payload)
                step_idx += 1
        if proc.poll() is not None:
            break
    rc = proc.wait(timeout=5)
    while True:
        r, _, _ = select.select([master], [], [], 0.1)
        if not r:
            break
        try:
            chunk = os.read(master, 4096)
            if not chunk:
                break
            buf += chunk
        except OSError:
            break
    os.close(master)
    return rc, buf

rc, raw = run_pty(
    ["--data", dir_create, "network", "create"],
    60,
    [
        (b"Network name", b"Nordic news\r"),
        (b"Start peer", b"\r"),
    ],
    no_color=True,
)
clean = ansi_re.sub(b"", raw).decode("utf-8", "replace")
assert rc == 0, f"create rc={rc}\n{clean}"
assert not sgr_color_re.search(raw), f"NO_COLOR emitted SGR: {raw!r}"
assert "millicores" not in clean, clean
assert "core" in clean, clean
for line in clean.splitlines():
    stripped = line.rstrip("\r")
    if stripped.startswith("The peer can fetch") or stripped.startswith("Peers can pass") or stripped.startswith("Warning:"):
        assert len(stripped) <= 60, f"line exceeded 60 cols ({len(stripped)}): {stripped!r}"
started_pos = clean.find("Peer started")
warn_pos = clean.find("cannot recover")
assert started_pos != -1 and warn_pos != -1 and warn_pos > started_pos, clean

ticket = subprocess.check_output(
    [owc, "--data", dir_create, "network", "invite"],
    env={**os.environ, "OWC_TEST_CHECK_PAGES": check_page, "OWC_DIRECT_ONLY": "1"},
).decode().strip()
with open(inv_file, "w") as f:
    f.write(ticket + "\n")

rc, raw = run_pty(
    ["--data", dir_join, "join", "--stdin"],
    80,
    [(b"Start peer", b"\r")],
    stdin_path=inv_file,
    no_color=True,
)
clean = ansi_re.sub(b"", raw).decode("utf-8", "replace")
assert rc == 0, f"join --stdin rc={rc}\n{clean}"
assert "✓ Invitation read" in clean, clean
assert ticket not in clean, clean
started_pos = clean.find("Peer started")
warn_pos = clean.find("cannot recover")
assert started_pos != -1 and warn_pos != -1 and warn_pos > started_pos, clean

bad_secret = "owc3badhiddenpaste9999999"
rc, raw = run_pty(
    ["--data", dir_bad, "join"],
    80,
    [(b"Paste invitation", (bad_secret + "\r").encode())],
    no_color=True,
)
clean = ansi_re.sub(b"", raw).decode("utf-8", "replace")
assert rc != 0, f"expected non-zero for bad paste:\n{clean}"
assert "Invitation read" not in clean, clean
assert bad_secret not in clean, clean

subprocess.run([owc, "--data", dir_create, "peer", "stop"], check=True)
subprocess.run([owc, "--data", dir_join, "peer", "stop"], check=True)
"#;
    let output = Command::new("python3")
        .args([
            "-c",
            script,
            owc_bin(),
            check_page::check_page(),
            dir_create.path().to_str().unwrap(),
            dir_join.path().to_str().unwrap(),
            dir_bad.path().to_str().unwrap(),
            inv_file.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn cli_update_check_caches_for_status_reports_failures_and_guards_dev_build() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    create_stopped(data_arg).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /releases/tag/v9.9.9\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    let releases_url = format!("http://{addr}/releases");

    let check = Command::new(owc_bin())
        .env("OWC_RELEASES_URL", &releases_url)
        .args(["--data", data_arg, "update", "--check"])
        .output()
        .await
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("Update available: 9.9.9"), "{stdout}");

    let check_json = Command::new(owc_bin())
        .env("OWC_RELEASES_URL", &releases_url)
        .args(["--data", data_arg, "update", "--check", "--json"])
        .output()
        .await
        .unwrap();
    assert!(check_json.status.success(), "{check_json:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&check_json.stdout).unwrap();
    assert_eq!(parsed["status"], "updateAvailable");
    assert_eq!(parsed["latest"], "9.9.9");
    assert_eq!(parsed["current"], env!("CARGO_PKG_VERSION"));

    server.abort();

    let status_cached = run_cli(&["--data", data_arg, "status"]).await;
    let status_stderr = String::from_utf8_lossy(&status_cached.stderr);
    assert!(
        status_stderr.contains(env!("CARGO_PKG_VERSION")),
        "{status_stderr}"
    );
    assert!(status_stderr.contains("9.9.9 available"), "{status_stderr}");

    let status_json = run_cli(&["--data", data_arg, "status", "--json"]).await;
    assert!(status_json.status.success(), "{status_json:?}");
    let parsed_status: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    assert_eq!(parsed_status["softwareVersion"], env!("CARGO_PKG_VERSION"));

    let disabled = Command::new(owc_bin())
        .env("OWC_NO_UPDATE_CHECK", "1")
        .env("OWC_RELEASES_URL", "http://127.0.0.1:9/releases")
        .args(["--data", data_arg, "update", "--check"])
        .output()
        .await
        .unwrap();
    assert!(disabled.status.success(), "{disabled:?}");
    assert!(
        String::from_utf8_lossy(&disabled.stdout).contains("disabled"),
        "{disabled:?}"
    );

    let offline = Command::new(owc_bin())
        .env("OWC_RELEASES_URL", "http://127.0.0.1:9/releases")
        .args(["--data", data_arg, "update", "--check"])
        .output()
        .await
        .unwrap();
    assert!(!offline.status.success(), "{offline:?}");
    let offline_err = String::from_utf8_lossy(&offline.stderr);
    assert!(
        offline_err.contains("could not check for updates"),
        "{offline_err}"
    );

    let dev_guard = Command::new(owc_bin())
        .env("OWC_RELEASES_URL", &releases_url)
        .args(["--data", data_arg, "update"])
        .output()
        .await
        .unwrap();
    assert!(!dev_guard.status.success(), "{dev_guard:?}");
    let dev_err = String::from_utf8_lossy(&dev_guard.stderr);
    assert!(dev_err.contains("development build"), "{dev_err}");
}

#[tokio::test]
async fn multiline_network_and_fleet_invitations_work_via_stdin_and_hidden_prompt() {
    let host = Computer(short_dir());
    let contact_a = Computer(short_dir());
    let contact_b = Computer(short_dir());
    let contact_c = Computer(short_dir());
    let network_stdin = Computer(short_dir());
    let fleet_stdin = Computer(short_dir());
    let rejected = Computer(short_dir());
    let files = short_dir();
    let fleet_file = files.path().join("fleet.invitation");
    let redirected_log = files.path().join("join.log");

    host.run(&[
        "network",
        "create",
        "--name",
        "Nordic news archive for multi-line wrapped fleet invitations",
        "--yes",
    ])
    .await;
    let first = host.status().await;
    let network_id = first["networkId"].as_str().unwrap();
    let fleet_id = first["fleetId"].as_str().unwrap();

    let initial_ticket = host.run(&["network", "invite"]).await;
    for extra in [&contact_a, &contact_b, &contact_c] {
        assert!(
            extra
                .join(initial_ticket.trim(), &["--yes"])
                .await
                .status
                .success()
        );
    }
    tokio::time::timeout(
        Duration::from_secs(25),
        wait::until("four peers on the board", || async {
            let board: serde_json::Value =
                serde_json::from_str(&host.run(&["board", "--json"]).await).unwrap();
            (board["board"].as_array().unwrap().len() >= 4).then_some(())
        }),
    )
    .await
    .unwrap();

    let net_ticket = host.run(&["network", "invite"]).await;
    let net_ticket = net_ticket.trim();
    host.run(&["fleet", "invite", fleet_file.to_str().unwrap()])
        .await;
    let fleet_ticket = fs::read_to_string(&fleet_file).unwrap();
    let fleet_ticket = fleet_ticket.trim();
    assert!(
        fleet_ticket.len() > 1024,
        "expected fleet invitation > 1024 bytes, got {}",
        fleet_ticket.len()
    );

    let wrap = |ticket: &str| {
        let mut out = String::from("  \r\n");
        for (i, chunk) in ticket.as_bytes().chunks(41).enumerate() {
            let part = std::str::from_utf8(chunk).unwrap();
            match i % 3 {
                0 => out.push_str(&format!("{part}\n")),
                1 => out.push_str(&format!("  {part}\r\n")),
                _ => out.push_str(&format!("\t{part} \n")),
            }
        }
        out
    };
    let wrap_62_crlf = |ticket: &str| {
        ticket
            .as_bytes()
            .chunks(62)
            .map(|chunk| format!("{}\r\n", std::str::from_utf8(chunk).unwrap()))
            .collect::<String>()
    };

    let wrapped_net = wrap(net_ticket);
    let wrapped_fleet = wrap_62_crlf(fleet_ticket);
    assert_eq!(&wrapped_fleet.as_bytes()[1022..1024], b"\r\n");

    assert!(
        network_stdin
            .join(&wrapped_net, &["--yes", "--no-start"])
            .await
            .status
            .success()
    );
    let joined_net = network_stdin.status().await;
    assert_eq!(joined_net["networkId"], network_id);
    assert_ne!(joined_net["fleetId"], fleet_id);

    assert!(
        fleet_stdin
            .join(&wrapped_fleet, &["--yes", "--no-start"])
            .await
            .status
            .success()
    );
    let joined_fleet = fleet_stdin.status().await;
    assert_eq!(joined_fleet["networkId"], network_id);
    assert_eq!(joined_fleet["fleetId"], fleet_id);

    let mut tampered = net_ticket.as_bytes().to_owned();
    let mid = tampered.len() / 2;
    tampered[mid] = if tampered[mid] == b'a' { b'b' } else { b'a' };
    let tampered_wrapped = wrap(std::str::from_utf8(&tampered).unwrap());
    let truncated_wrapped = wrap(&net_ticket[..net_ticket.len() - 6]);
    for invalid in [&tampered_wrapped, &truncated_wrapped] {
        let output = rejected.join(invalid, &["--yes", "--no-start"]).await;
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(invalid.trim()));
        assert!(rejected.status().await.is_null());
    }

    let pty_bracketed = short_dir();
    let pty_plain = short_dir();
    let pty_split = short_dir();
    let pty_redirected = short_dir();
    let pty_cancel = short_dir();
    let pty_bad = short_dir();
    let script = r#"
import fcntl, os, pty, re, select, struct, subprocess, sys, termios, time

(
    owc,
    check_page,
    dir_bracketed,
    dir_plain,
    dir_split,
    dir_redirected,
    dir_cancel,
    dir_bad,
    redirected_log,
    wrapped_fleet,
    wrapped_net,
    tampered_wrapped,
) = sys.argv[1:]
ansi_re = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]")

def run_pty(args, steps, redirect_path=None):
    master, slave = pty.openpty()
    slave_check = os.dup(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 80, 0, 0))
    env = os.environ.copy()
    env["OWC_TEST_CHECK_PAGES"] = check_page
    env["OWC_DIRECT_ONLY"] = "1"
    env["NO_COLOR"] = "1"
    def preexec():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    log_file = open(redirect_path, "wb") if redirect_path else None
    try:
        proc = subprocess.Popen(
            [owc] + args,
            stdin=slave,
            stdout=log_file if log_file else slave,
            stderr=log_file if log_file else slave,
            env=env,
            preexec_fn=preexec,
            close_fds=True,
        )
    finally:
        os.close(slave)
        if log_file:
            log_file.close()
    buf = b""
    step_idx = 0
    deadline = time.time() + 25
    while time.time() < deadline:
        r, _, _ = select.select([master], [], [], 0.1)
        if r:
            try:
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                buf += chunk
            except OSError:
                break
        if step_idx < len(steps):
            marker, chunks = steps[step_idx]
            if marker in ansi_re.sub(b"", buf):
                time.sleep(0.05)
                for delay, payload in chunks:
                    if delay:
                        time.sleep(delay)
                    os.write(master, payload)
                step_idx += 1
        if proc.poll() is not None:
            break
    rc = proc.wait(timeout=5)
    queued = struct.unpack("I", fcntl.ioctl(slave_check, termios.FIONREAD, b"\x00\x00\x00\x00"))[0]
    while True:
        r, _, _ = select.select([master], [], [], 0.1)
        if not r:
            break
        try:
            chunk = os.read(master, 4096)
            if not chunk:
                break
            buf += chunk
        except OSError:
            break
    os.close(slave_check)
    os.close(master)
    return rc, ansi_re.sub(b"", buf).decode("utf-8", "replace"), queued

bracketed_payload = b"\x1b[200~" + wrapped_fleet.encode() + b"\x1b[201~\r"
rc, clean, queued = run_pty(
    ["--data", dir_bracketed, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, bracketed_payload)])],
)
assert rc == 0, f"bracketed paste rc={rc}\n{clean}"
assert queued == 0, f"left {queued} bytes in tty queue"
assert "Invitation read" in clean, clean
assert "owc3" not in clean, clean

plain_payload = wrapped_fleet.encode()
rc, clean, queued = run_pty(
    ["--data", dir_plain, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, plain_payload)])],
)
assert rc == 0, f"plain >1024-byte paste rc={rc}\n{clean}"
assert queued == 0, f"left {queued} bytes in tty queue"
assert "Invitation read" in clean, clean
assert "owc3" not in clean, clean

rc, clean, queued = run_pty(
    ["--data", dir_split, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, plain_payload[:1024]), (0.02, plain_payload[1024:])])],
)
assert rc == 0, f"split-at-1024 paste rc={rc}\n{clean}"
assert queued == 0, f"left {queued} bytes in tty queue"
assert "Invitation read" in clean, clean
assert "owc3" not in clean, clean

rc, clean, queued = run_pty(
    ["--data", dir_redirected, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, wrapped_net.encode())])],
    redirect_path=redirected_log,
)
with open(redirected_log, "r", encoding="utf-8", errors="replace") as f:
    logged = f.read()
assert rc == 0, f"redirected join rc={rc}\ntty={clean}\nlog={logged}"
assert queued == 0, f"left {queued} bytes in tty queue"
assert "Paste invitation" in clean, f"prompt missing from tty: {clean!r}"
assert "Paste invitation" not in logged, f"prompt leaked into log: {logged!r}"
assert "owc3" not in clean and "owc3" not in logged

rc, clean, queued = run_pty(
    ["--data", dir_cancel, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, b"\x1b[200~owc3partial\x03")])],
)
assert rc != 0, f"expected ctrl-c cancellation:\n{clean}"
assert "setup cancelled" in clean, clean
assert "owc3" not in clean, clean

bad_payload = b"\x1b[200~" + tampered_wrapped.encode() + b"\x1b[201~\r"
rc, clean, queued = run_pty(
    ["--data", dir_bad, "join", "--yes", "--no-start"],
    [(b"Paste invitation", [(0.0, bad_payload)])],
)
assert rc != 0, f"expected tampered paste failure:\n{clean}"
assert queued == 0, f"left {queued} bytes in tty queue"
assert "Invitation read" not in clean, clean
assert "owc3" not in clean, clean
"#;
    let output = Command::new("python3")
        .args([
            "-c",
            script,
            owc_bin(),
            check_page::check_page(),
            pty_bracketed.path().to_str().unwrap(),
            pty_plain.path().to_str().unwrap(),
            pty_split.path().to_str().unwrap(),
            pty_redirected.path().to_str().unwrap(),
            pty_cancel.path().to_str().unwrap(),
            pty_bad.path().to_str().unwrap(),
            redirected_log.to_str().unwrap(),
            &wrapped_fleet,
            &wrapped_net,
            &tampered_wrapped,
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let bracketed_peer = Computer(pty_bracketed);
    assert_eq!(bracketed_peer.status().await["fleetId"], fleet_id);
    let plain_peer = Computer(pty_plain);
    assert_eq!(plain_peer.status().await["fleetId"], fleet_id);
    let split_peer = Computer(pty_split);
    assert_eq!(split_peer.status().await["fleetId"], fleet_id);
    let redirected_peer = Computer(pty_redirected);
    assert_eq!(redirected_peer.status().await["networkId"], network_id);
    let cancel_peer = Computer(pty_cancel);
    assert!(cancel_peer.status().await.is_null());
    let bad_peer = Computer(pty_bad);
    assert!(bad_peer.status().await.is_null());
}

fn write_test_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn make_fake_systemctl(bin_dir: &Path, unit_dir: &Path, state_dir: &Path) -> std::path::PathBuf {
    let log = state_dir.join("systemctl.log");
    let pid_file = state_dir.join("service.pid");
    let enabled_file = state_dir.join("service.enabled");
    let failed_file = state_dir.join("service.failed");
    let script = format!(
        r#"echo "systemctl $*" >> "{log}"
[ "$1" = "--user" ] && shift
case "$1" in
  show-environment)
    exit 0
    ;;
  daemon-reload)
    exit 0
    ;;
  reset-failed)
    rm -f "{failed}"
    exit 0
    ;;
  enable)
    touch "{enabled}"
    exit 0
    ;;
  is-enabled)
    if [ -f "{enabled}" ]; then
      echo enabled
      exit 0
    fi
    echo disabled
    exit 1
    ;;
  is-failed)
    if [ -f "{failed}" ]; then
      echo failed
      exit 0
    fi
    echo inactive
    exit 1
    ;;
  disable)
    rm -f "{enabled}"
    if [ "$2" = "--now" ] && [ -f "{pid}" ]; then
      kill -TERM "$(cat "{pid}")" 2>/dev/null || true
      rm -f "{pid}"
    fi
    exit 0
    ;;
  is-active)
    if [ -f "{pid}" ] && kill -0 "$(cat "{pid}")" 2>/dev/null; then
      echo active
      exit 0
    fi
    echo inactive
    exit 3
    ;;
  stop)
    if [ -f "{pid}" ]; then
      kill -TERM "$(cat "{pid}")" 2>/dev/null || true
      rm -f "{pid}"
    fi
    exit 0
    ;;
  start|restart)
    rm -f "{failed}"
    if [ -f "{pid}" ]; then
      kill -TERM "$(cat "{pid}")" 2>/dev/null || true
      rm -f "{pid}"
    fi
    unit="{unit}"
    [ -f "$unit" ] || exit 1
    python3 - "$unit" "{pid}" "{failed}" <<'PY'
import os, re, shlex, subprocess, sys

unit_path, pid_path, failed_path = sys.argv[1:4]
text = open(unit_path, encoding="utf-8").read()
env = {{"HOME": os.environ["HOME"], "PATH": os.environ.get("PATH", "/usr/bin:/bin")}}
log_path = None
exec_args = None
for line in text.splitlines():
    if line.startswith("Environment="):
        raw = line[len("Environment="):]
        item = shlex.split(raw)[0].replace("%%", "%")
        key, val = item.split("=", 1)
        env[key] = val
    elif line.startswith("StandardError=append:"):
        log_path = line[len("StandardError=append:"):].replace("%%", "%")
    elif line.startswith("ExecStart="):
        parts = shlex.split(line[len("ExecStart="):])
        exec_args = [p.replace("%%", "%").replace("$$", "$") for p in parts]

if not exec_args:
    sys.exit(1)

if log_path:
    os.makedirs(os.path.dirname(log_path), exist_ok=True)
    out = open(log_path, "ab")
else:
    out = subprocess.DEVNULL

runner = subprocess.Popen(
    [
        sys.executable,
        "-c",
        (
            "import os, subprocess, sys\n"
            "pid_path, failed_path = sys.argv[1], sys.argv[2]\n"
            "args = sys.argv[3:]\n"
            "p = subprocess.Popen(args, stdin=subprocess.DEVNULL)\n"
            "with open(pid_path, 'w') as f:\n"
            "    f.write(str(p.pid))\n"
            "rc = p.wait()\n"
            "if rc != 0:\n"
            "    open(failed_path, 'w').close()\n"
        ),
        pid_path,
        failed_path,
        *exec_args,
    ],
    env=env,
    stdin=subprocess.DEVNULL,
    stdout=out,
    stderr=out,
    start_new_session=True,
)
for _ in range(100):
    if os.path.exists(pid_path):
        break
    import time
    time.sleep(0.01)
PY
    exit 0
    ;;
esac
exit 0"#,
        log = log.display(),
        enabled = enabled_file.display(),
        failed = failed_file.display(),
        pid = pid_file.display(),
        unit = unit_dir.join("owc.service").display(),
    );
    write_test_script(bin_dir, "systemctl", &script);
    log
}

fn make_fake_launchctl(bin_dir: &Path, state_dir: &Path) -> std::path::PathBuf {
    let log = state_dir.join("launchctl.log");
    let pid_file = state_dir.join("launchd.pid");
    let enabled_file = state_dir.join("launchd.enabled");
    let script = format!(
        r#"echo "launchctl $*" >> "{log}"
case "$1" in
  print)
    case "$2" in
      */*/*)
        if [ -f "{pid}" ] && kill -0 "$(cat "{pid}")" 2>/dev/null; then
          exit 0
        fi
        exit 113
        ;;
      *)
        exit 0
        ;;
    esac
    ;;
  enable)
    touch "{enabled}"
    exit 0
    ;;
  disable)
    rm -f "{enabled}"
    exit 0
    ;;
  bootout)
    if [ -f "{pid}" ]; then
      kill -TERM "$(cat "{pid}")" 2>/dev/null || true
      rm -f "{pid}"
    fi
    exit 0
    ;;
  bootstrap)
    plist="$3"
    [ -f "$plist" ] || exit 1
    python3 - "$plist" "{pid}" <<'PY'
import os, plistlib, subprocess, sys

plist_path, pid_path = sys.argv[1:3]
with open(plist_path, "rb") as f:
    data = plistlib.load(f)
env = {{"HOME": os.environ["HOME"], "PATH": os.environ.get("PATH", "/usr/bin:/bin")}}
env.update(data.get("EnvironmentVariables", {{}}))
log_path = data.get("StandardErrorPath")
if log_path:
    os.makedirs(os.path.dirname(log_path), exist_ok=True)
    out = open(log_path, "ab")
else:
    out = subprocess.DEVNULL
proc = subprocess.Popen(
    data["ProgramArguments"],
    env=env,
    stdin=subprocess.DEVNULL,
    stdout=out,
    stderr=out,
    start_new_session=True,
)
with open(pid_path, "w") as f:
    f.write(str(proc.pid))
PY
    exit 0
    ;;
esac
exit 0"#,
        log = log.display(),
        enabled = enabled_file.display(),
        pid = pid_file.display(),
    );
    write_test_script(bin_dir, "launchctl", &script);
    log
}

#[tokio::test]
async fn boot_service_linux_lifecycle_linger_fallback_and_custom_data_isolation() {
    let root = short_dir();
    let home = root.path().join("h");
    let unit_dir = root.path().join("u");
    let bin_dir = root.path().join("b");
    let state_dir = root.path().join("s");
    let custom_data = short_dir();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&unit_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    let log = make_fake_systemctl(&bin_dir, &unit_dir, &state_dir);
    let loginctl_log = state_dir.join("loginctl.log");
    write_test_script(
        &bin_dir,
        "loginctl",
        &format!(
            "echo \"loginctl $*\" >> \"{}\"\nif [ \"$3\" = show-user ]; then echo no; exit 0; fi\nexit 1",
            loginctl_log.display()
        ),
    );

    let run_with_service = |args: &[&str]| {
        let mut cmd = Command::new(owc_bin());
        cmd.env("HOME", &home)
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .env("OWC_TEST_SERVICE_DIR", &unit_dir)
            .env("OWC_TEST_SERVICE_BIN", &bin_dir)
            .env("OWC_TEST_SERVICE_OS", "linux")
            .env("OWC_TEST_SERVICE_USER", "alice")
            .args(args);
        async move { cmd.output().await.unwrap() }
    };

    let created = run_with_service(&["network", "create", "--yes"]).await;
    assert!(
        created.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );
    let create_stderr = String::from_utf8_lossy(&created.stderr);
    assert!(
        create_stderr.contains("sudo loginctl enable-linger alice"),
        "{create_stderr}"
    );
    let unit_file = unit_dir.join("owc.service");
    assert!(unit_file.is_file());
    let unit_text = fs::read_to_string(&unit_file).unwrap();
    assert!(unit_text.contains("Restart=on-failure"), "{unit_text}");
    assert!(unit_text.contains("StartLimitBurst=5"), "{unit_text}");
    assert!(state_dir.join("service.enabled").is_file());

    let status = run_with_service(&["status"]).await;
    assert!(status.status.success(), "{status:?}");

    let stopped = run_with_service(&["peer", "stop"]).await;
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!state_dir.join("service.enabled").exists());
    assert!(unit_file.is_file());
    let after_stop = run_with_service(&["status"]).await;
    assert!(!after_stop.status.success());

    let restarted = run_with_service(&["peer", "start"]).await;
    assert!(restarted.status.success(), "{restarted:?}");
    assert!(state_dir.join("service.enabled").is_file());
    assert!(run_with_service(&["status"]).await.status.success());

    let calls_before_custom = fs::read_to_string(&log).unwrap();
    let custom_arg = custom_data.path().to_str().unwrap();
    let custom_create =
        run_with_service(&["--data", custom_arg, "network", "create", "--yes"]).await;
    assert!(custom_create.status.success(), "{custom_create:?}");
    let custom_stop = run_with_service(&["--data", custom_arg, "peer", "stop"]).await;
    assert!(custom_stop.status.success(), "{custom_stop:?}");
    let custom_delete =
        run_with_service(&["--data", custom_arg, "peer", "delete", "--yes", "--discard"]).await;
    assert!(custom_delete.status.success(), "{custom_delete:?}");
    assert_eq!(fs::read_to_string(&log).unwrap(), calls_before_custom);

    let deleted = run_with_service(&["peer", "delete", "--yes", "--discard"]).await;
    assert!(deleted.status.success(), "{deleted:?}");
    assert!(!unit_file.exists());
    assert!(!state_dir.join("service.enabled").exists());
    let all_calls = fs::read_to_string(&log).unwrap();
    assert!(
        all_calls.contains("systemctl --user disable --now owc.service"),
        "{all_calls}"
    );
    assert!(
        all_calls.contains("systemctl --user daemon-reload"),
        "{all_calls}"
    );

    let no_systemd_bin = root.path().join("no-systemd");
    fs::create_dir_all(&no_systemd_bin).unwrap();
    write_test_script(&no_systemd_bin, "systemctl", "exit 1");
    let fallback_create = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SERVICE_DIR", &unit_dir)
        .env("OWC_TEST_SERVICE_BIN", &no_systemd_bin)
        .env("OWC_TEST_SERVICE_OS", "linux")
        .args(["network", "create", "--yes"])
        .output()
        .await
        .unwrap();
    assert!(fallback_create.status.success(), "{fallback_create:?}");
    let fallback_stderr = String::from_utf8_lossy(&fallback_create.stderr);
    assert!(
        fallback_stderr.contains("will not start by itself after a reboot"),
        "{fallback_stderr}"
    );
    assert!(!unit_file.exists());
    let fallback_status = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(["status"])
        .output()
        .await
        .unwrap();
    assert!(fallback_status.status.success(), "{fallback_status:?}");
    let fallback_stop = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SERVICE_DIR", &unit_dir)
        .env("OWC_TEST_SERVICE_BIN", &no_systemd_bin)
        .env("OWC_TEST_SERVICE_OS", "linux")
        .args(["peer", "stop"])
        .output()
        .await
        .unwrap();
    assert!(fallback_stop.status.success(), "{fallback_stop:?}");
}

#[tokio::test]
async fn boot_service_macos_launchagent_lifecycle() {
    let root = short_dir();
    let home = root.path().join("h");
    let unit_dir = root.path().join("u");
    let bin_dir = root.path().join("b");
    let state_dir = root.path().join("s");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&unit_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    let log = make_fake_launchctl(&bin_dir, &state_dir);

    let run_macos = |args: &[&str]| {
        let mut cmd = Command::new(owc_bin());
        cmd.env("HOME", &home)
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .env("OWC_TEST_SERVICE_DIR", &unit_dir)
            .env("OWC_TEST_SERVICE_BIN", &bin_dir)
            .env("OWC_TEST_SERVICE_OS", "macos")
            .env("OWC_TEST_SERVICE_UID", "501")
            .args(args);
        async move { cmd.output().await.unwrap() }
    };

    let created = run_macos(&["network", "create", "--yes"]).await;
    assert!(created.status.success(), "{created:?}");
    let plist = unit_dir.join("org.openwebcorpus.owc.plist");
    assert!(plist.is_file());
    let plist_text = fs::read_to_string(&plist).unwrap();
    assert!(
        plist_text.contains("<key>SuccessfulExit</key>\n    <false/>"),
        "{plist_text}"
    );
    assert!(state_dir.join("launchd.enabled").is_file());
    assert!(run_macos(&["status"]).await.status.success());

    let stopped = run_macos(&["peer", "stop"]).await;
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!state_dir.join("launchd.enabled").exists());
    assert!(!run_macos(&["status"]).await.status.success());

    let started = run_macos(&["peer", "start"]).await;
    assert!(started.status.success(), "{started:?}");
    assert!(state_dir.join("launchd.enabled").is_file());
    assert!(run_macos(&["status"]).await.status.success());

    let deleted = run_macos(&["peer", "delete", "--yes", "--discard"]).await;
    assert!(deleted.status.success(), "{deleted:?}");
    assert!(!plist.exists());
    let calls = fs::read_to_string(&log).unwrap();
    assert!(
        calls.contains("launchctl enable gui/501/org.openwebcorpus.owc"),
        "{calls}"
    );
    assert!(
        calls.contains("launchctl disable gui/501/org.openwebcorpus.owc"),
        "{calls}"
    );
    assert!(
        calls.contains("launchctl bootout gui/501/org.openwebcorpus.owc"),
        "{calls}"
    );
}

#[tokio::test]
async fn owc_update_restarts_through_service_with_single_peer_on_new_version() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let root = short_dir();
    let home = root.path().join("h");
    let install_dir = root.path().join("i");
    let unit_dir = root.path().join("u");
    let bin_dir = root.path().join("b");
    let state_dir = root.path().join("s");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&install_dir).unwrap();
    fs::create_dir_all(&unit_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    let installed_owc = install_dir.join("owc");
    fs::copy(owc_bin(), &installed_owc).unwrap();
    fs::set_permissions(&installed_owc, fs::Permissions::from_mode(0o755)).unwrap();

    let log = make_fake_systemctl(&bin_dir, &unit_dir, &state_dir);
    write_test_script(&bin_dir, "loginctl", "echo yes\nexit 0");

    let run_installed = |args: &[&str], releases_url: Option<&str>| {
        let mut cmd = Command::new(&installed_owc);
        cmd.env("HOME", &home)
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .env("OWC_TEST_SERVICE_DIR", &unit_dir)
            .env("OWC_TEST_SERVICE_BIN", &bin_dir)
            .env("OWC_TEST_SERVICE_OS", "linux")
            .env("OWC_TEST_SERVICE_USER", "alice")
            .env("OWC_NO_BROWSER", "1")
            .args(args);
        if let Some(url) = releases_url {
            cmd.env("OWC_RELEASES_URL", url);
        }
        async move { cmd.output().await.unwrap() }
    };

    let created = run_installed(&["network", "create", "--yes"], None).await;
    assert!(created.status.success(), "{created:?}");
    let before_pid: u32 = fs::read_to_string(state_dir.join("service.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let marker = state_dir.join("new-version-started");
    let new_script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "owc 9.9.9"
  exit 0
fi
if [ "$1" = "peer" ] && [ "$2" = "start" ]; then
  echo "9.9.9" > "{marker}"
fi
exec "{real_owc}" "$@"
"#,
        marker = marker.display(),
        real_owc = owc_bin(),
    );
    let target = owc_update::current_target().unwrap();
    let archive_name = owc_update::cli_archive_name(target);
    let archive_path = root.path().join(&archive_name);
    let sums_path = root.path().join("SHA256SUMS.txt");
    let build_archive = Command::new("python3")
        .args([
            "-c",
            r#"import hashlib, io, sys, tarfile
archive_path, sums_path, archive_name, body = sys.argv[1:5]
data = body.encode("utf-8")
buf = io.BytesIO()
with tarfile.open(fileobj=buf, mode="w:gz") as tar:
    info = tarfile.TarInfo("owc")
    info.size = len(data)
    info.mode = 0o755
    tar.addfile(info, io.BytesIO(data))
raw = buf.getvalue()
with open(archive_path, "wb") as f:
    f.write(raw)
digest = hashlib.sha256(raw).hexdigest()
with open(sums_path, "w", encoding="utf-8") as f:
    f.write(f"{digest}  {archive_name}\n")
"#,
            archive_path.to_str().unwrap(),
            sums_path.to_str().unwrap(),
            &archive_name,
            &new_script,
        ])
        .output()
        .await
        .unwrap();
    assert!(build_archive.status.success(), "{build_archive:?}");
    let archive_bytes = fs::read(&archive_path).unwrap();
    let sums_bytes = fs::read(&sums_path).unwrap();
    let download_route = format!("/releases/download/v9.9.9/{archive_name}");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let archive_bytes = archive_bytes.clone();
            let sums_bytes = sums_bytes.clone();
            let download_route = download_route.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/releases/latest" {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /releases/tag/v9.9.9\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                } else if path == "/releases/download/v9.9.9/SHA256SUMS.txt" {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        sums_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&sums_bytes).await;
                } else if path == download_route {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        archive_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&archive_bytes).await;
                } else {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    let releases_url = format!("http://{addr}/releases");

    let updated = run_installed(&["update"], Some(&releases_url)).await;
    server.abort();
    assert!(
        updated.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&updated.stdout),
        String::from_utf8_lossy(&updated.stderr)
    );
    assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "9.9.9");
    let version = Command::new(&installed_owc)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), "owc 9.9.9");

    let after_pid: u32 = fs::read_to_string(state_dir.join("service.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(before_pid, after_pid);
    let old_alive = Command::new("kill")
        .args(["-0", &before_pid.to_string()])
        .status()
        .await
        .unwrap();
    assert!(!old_alive.success());
    let calls = fs::read_to_string(&log).unwrap();
    assert!(
        calls.contains("systemctl --user stop owc.service"),
        "{calls}"
    );
    assert!(
        calls.contains("systemctl --user restart owc.service"),
        "{calls}"
    );
    assert!(run_installed(&["status"], None).await.status.success());

    let cleanup = run_installed(&["peer", "delete", "--yes", "--discard"], None).await;
    assert!(cleanup.status.success(), "{cleanup:?}");
    assert!(!unit_dir.join("owc.service").exists());
}

#[tokio::test]
async fn boot_service_preserves_env_vars_with_clean_env_and_reports_startup_failure() {
    for (os, pid_name) in [("linux", "service.pid"), ("macos", "launchd.pid")] {
        let root = short_dir();
        let home = root.path().join("h");
        let unit_dir = root.path().join("u");
        let bin_dir = root.path().join("b");
        let state_dir = root.path().join("s");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&unit_dir).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        if os == "linux" {
            make_fake_systemctl(&bin_dir, &unit_dir, &state_dir);
            write_test_script(&bin_dir, "loginctl", "echo yes\nexit 0");
        } else {
            make_fake_launchctl(&bin_dir, &state_dir);
        }

        let created = Command::new(owc_bin())
            .env("HOME", &home)
            .env("OWC_DIRECT_ONLY", "1")
            .env("OWC_NO_UPDATE_CHECK", "1")
            .env("RUST_LOG", "info,owc=debug")
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .env("OWC_TEST_SERVICE_DIR", &unit_dir)
            .env("OWC_TEST_SERVICE_BIN", &bin_dir)
            .env("OWC_TEST_SERVICE_OS", os)
            .env("OWC_TEST_SERVICE_USER", "alice")
            .env("OWC_TEST_SERVICE_UID", "501")
            .args(["network", "create", "--yes"])
            .output()
            .await
            .unwrap();
        assert!(
            created.status.success(),
            "os={os}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&created.stdout),
            String::from_utf8_lossy(&created.stderr)
        );

        let pid: u32 = fs::read_to_string(state_dir.join(pid_name))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        if cfg!(target_os = "linux") {
            let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
            let vars: Vec<String> = environ
                .split(|b| *b == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            assert!(
                vars.iter().any(|v| v == "OWC_DIRECT_ONLY=1"),
                "os={os}: {vars:?}"
            );
            assert!(
                vars.iter().any(|v| v == "OWC_NO_UPDATE_CHECK=1"),
                "os={os}: {vars:?}"
            );
            assert!(
                vars.iter().any(|v| v == "RUST_LOG=info,owc=debug"),
                "os={os}: {vars:?}"
            );
        }

        let stopped = Command::new(owc_bin())
            .env("HOME", &home)
            .env("OWC_TEST_SERVICE_DIR", &unit_dir)
            .env("OWC_TEST_SERVICE_BIN", &bin_dir)
            .env("OWC_TEST_SERVICE_OS", os)
            .env("OWC_TEST_SERVICE_UID", "501")
            .args(["peer", "stop"])
            .output()
            .await
            .unwrap();
        assert!(stopped.status.success(), "{stopped:?}");

        if os == "linux" {
            let contrib = home.join(".local/share/owc/peer/contribution.json");
            fs::write(&contrib, "{not valid json").unwrap();
            let failed_start = Command::new(owc_bin())
                .env("HOME", &home)
                .env("OWC_DIRECT_ONLY", "1")
                .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
                .env("OWC_TEST_SERVICE_DIR", &unit_dir)
                .env("OWC_TEST_SERVICE_BIN", &bin_dir)
                .env("OWC_TEST_SERVICE_OS", "linux")
                .env("OWC_TEST_SERVICE_USER", "alice")
                .args(["peer", "start"])
                .output()
                .await
                .unwrap();
            assert!(!failed_start.status.success());
            let err = String::from_utf8_lossy(&failed_start.stderr);
            assert!(err.contains("contribution.json"), "{err}");
            assert!(!state_dir.join("service.enabled").exists());
        }
    }
}

#[tokio::test]
async fn setup_no_start_propagates_failed_disable_and_stop() {
    let root = short_dir();
    let home = root.path().join("h");
    let unit_dir = root.path().join("u");
    let bin_dir = root.path().join("b");
    let state_dir = root.path().join("s");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&unit_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    make_fake_systemctl(&bin_dir, &unit_dir, &state_dir);
    write_test_script(&bin_dir, "loginctl", "echo yes\nexit 0");

    let created = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SERVICE_DIR", &unit_dir)
        .env("OWC_TEST_SERVICE_BIN", &bin_dir)
        .env("OWC_TEST_SERVICE_OS", "linux")
        .args(["network", "create", "--solo", "--yes"])
        .output()
        .await
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    assert!(unit_dir.join("owc.service").is_file());

    let fail_disable_bin = root.path().join("fail-disable");
    fs::create_dir_all(&fail_disable_bin).unwrap();
    write_test_script(
        &fail_disable_bin,
        "systemctl",
        r#"[ "$1" = "--user" ] && shift
case "$1" in
  show-environment|stop|reset-failed) exit 0 ;;
  is-active) echo inactive; exit 3 ;;
  disable) echo "Permission denied disabling owc.service" >&2; exit 1 ;;
esac
exit 0"#,
    );

    let promoted = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SERVICE_DIR", &unit_dir)
        .env("OWC_TEST_SERVICE_BIN", &fail_disable_bin)
        .env("OWC_TEST_SERVICE_OS", "linux")
        .args(["network", "create", "--name=Team", "--yes", "--no-start"])
        .output()
        .await
        .unwrap();
    assert!(!promoted.status.success(), "{promoted:?}");
    let promote_err = String::from_utf8_lossy(&promoted.stderr);
    assert!(
        promote_err.contains("could not disable automatic startup")
            && promote_err.contains("Permission denied disabling owc.service"),
        "{promote_err}"
    );

    let replaced = Command::new(owc_bin())
        .env("HOME", &home)
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .env("OWC_TEST_SERVICE_DIR", &unit_dir)
        .env("OWC_TEST_SERVICE_BIN", &fail_disable_bin)
        .env("OWC_TEST_SERVICE_OS", "linux")
        .args([
            "network",
            "create",
            "--yes",
            "--replace",
            "--discard",
            "--no-start",
        ])
        .output()
        .await
        .unwrap();
    assert!(!replaced.status.success(), "{replaced:?}");
    let replace_err = String::from_utf8_lossy(&replaced.stderr);
    assert!(
        replace_err.contains("could not disable automatic startup")
            && replace_err.contains("Permission denied disabling owc.service"),
        "{replace_err}"
    );
}
