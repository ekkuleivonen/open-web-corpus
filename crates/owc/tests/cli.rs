#[allow(dead_code)]
mod check_page;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use owc_control::{ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, peer_dir, socket_path};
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
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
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
            "--data", data_arg, "crawl", "--file", "p.txt", "--limit", "5",
        ],
        vec![
            "--data",
            data_arg,
            "crawl",
            "example.com/*",
            "--name",
            "news",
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
    assert!(String::from_utf8_lossy(&stopped.stderr).starts_with("owc: My collection · "));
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
    let refused = String::from_utf8_lossy(&again.stderr);
    assert!(refused.contains("peer is in My collection"), "{refused}");
    assert!(refused.contains("--replace"), "{refused}");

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
    assert_eq!(line_value(&status, "peer "), Some(created_peer.as_str()));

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
    assert!(String::from_utf8_lossy(&stopped.stderr).starts_with("owc: Other collection · "));
    assert_ne!(
        line_value(&String::from_utf8(replaced.stdout).unwrap(), "peer "),
        Some(created_peer.as_str())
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
async fn an_older_collection_is_kept_until_replaced_and_never_adopted() {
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
    assert!(!result.status.success());
    let refused = String::from_utf8_lossy(&result.stderr);
    assert!(refused.contains("older OWC version"), "{refused}");
    assert!(refused.contains(&old.display().to_string()), "{refused}");
    assert!(refused.contains("--replace"), "{refused}");
    assert!(!peer_dir(dir.path()).exists());
    assert_eq!(fs::read(&evidence).unwrap(), b"keep");

    let replaced = run_cli(&[create.as_slice(), &["--replace"]].concat()).await;
    assert!(replaced.status.success(), "{replaced:?}");
    assert!(!dir.path().join("networks").exists());
    assert!(peer_dir(dir.path()).join("peer.key").exists());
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
async fn the_network_age_seals_idle_tables_without_an_open_chunk() {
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
                !output.status.success() && error.contains(flag) && error.contains("1.."),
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
        (Some(r#"{"disk_bytes":0}"#), "disk_bytes"),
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
async fn invitation_links_distinct_identities_and_exchanges_only_current_contributions() {
    let a = Computer(short_dir());
    let b = Computer(short_dir());
    a.run(&[
        "network",
        "create",
        "--yes",
        "--max-age-seconds",
        "60",
        "--segment-archive-bytes",
        "65536",
    ])
    .await;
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
    assert_eq!(
        first["protection"],
        serde_json::json!({"max_age_seconds":60, "segment_archive_bytes":65536})
    );
    assert_eq!(first["protection"], second["protection"]);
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
async fn a_network_without_protection_settings_is_kept_and_not_started() {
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
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("create or join a network to replace it")
    );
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
    alice.sees(first["peerId"].as_str().unwrap(), None).await;
    assert_eq!(alice.status().await["peerId"], second["peerId"]);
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

    desktop.run(&["fleet", "remove", &desktop_id]).await;
    assert_eq!(
        desktop.status().await["removed"],
        serde_json::json!([&desktop_id])
    );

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
