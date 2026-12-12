use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use owc_control::{
    ControlListener, MAIN_NETWORK, MAX_SOCKET_PATH_BYTES, RUN_DIR, network_dir, socket_path,
};
use owc_store::{CaptureRecord, Part, Store};
use tokio::io::{AsyncBufReadExt, BufReader};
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
    Command::new(owc_bin()).args(args).output().await.unwrap()
}

async fn wait_for_status(data: &Path, network: Option<&str>) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    let data_arg = data.to_str().unwrap();
    loop {
        let mut args = vec!["--data", data_arg];
        if let Some(network) = network {
            args.extend(["--network", network]);
        }
        args.push("status");
        let output = run_cli(&args).await;
        if output.status.success() {
            return String::from_utf8(output.stdout).unwrap();
        }
        assert!(Instant::now() < deadline, "owc peer run never became ready");
        sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn cli_peer_run_status_stop_and_lock_contention() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    let sock = socket_path(&network_dir(dir.path(), MAIN_NETWORK));

    let before = run_cli(&["--data", data_arg, "-n", "lab", "status"]).await;
    assert!(!before.status.success());
    let stderr = String::from_utf8_lossy(&before.stderr);
    assert!(stderr.contains("peer is not running"));
    assert!(stderr.contains(&format!("owc --data {data_arg} -n lab peer start")));

    let mut first = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let status = wait_for_status(dir.path(), None).await;
    assert!(status.contains("network owc-main"));
    assert!(status.contains("status running"));
    assert!(status.contains("active crawls 0"));

    let second = run_cli(&["--data", data_arg, "peer", "run"]).await;
    assert!(!second.status.success());
    assert!(sock.exists());

    let still_up = run_cli(&["--data", data_arg, "status"]).await;
    assert!(still_up.status.success());

    let stopped = run_cli(&["--data", data_arg, "peer", "stop"]).await;
    assert!(stopped.status.success());
    assert!(first.wait().await.unwrap().success());
    assert!(!sock.exists());

    let after = run_cli(&["--data", data_arg, "status"]).await;
    assert!(!after.status.success());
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
        store.record(&part, record, None).unwrap();
    }
    store.seal(&part).unwrap();
}

#[tokio::test]
async fn cli_sql_answers_from_the_running_peers_store() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    store_with_failed_fetches(&network_dir(dir.path(), MAIN_NETWORK));
    let mut peer = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(dir.path(), None).await;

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
    let sock = socket_path(&network_dir(dir.path(), MAIN_NETWORK));

    let mut crashed = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_status(dir.path(), None).await;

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
    wait_for_status(dir.path(), None).await;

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
async fn cli_runs_two_networks_side_by_side_and_switches_selected() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();

    let bad_use = run_cli(&["--data", data_arg, "network", "use", "missing"]).await;
    assert!(!bad_use.status.success());
    assert!(String::from_utf8_lossy(&bad_use.stderr).contains("no network named"));

    let mut main_peer = Command::new(owc_bin())
        .args(["--data", data_arg, "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut work_peer = Command::new(owc_bin())
        .args(["--data", data_arg, "-n", "work", "peer", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let main_status = wait_for_status(dir.path(), Some("owc-main")).await;
    let work_status = wait_for_status(dir.path(), Some("work")).await;
    assert!(main_status.contains("network owc-main"));
    assert!(work_status.contains("network work"));
    let peer_line = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("peer "))
            .unwrap()
            .to_owned()
    };
    assert_ne!(peer_line(&main_status), peer_line(&work_status));

    let listed = run_cli(&["--data", data_arg, "network", "list"]).await;
    assert!(listed.status.success());
    let listed_text = String::from_utf8(listed.stdout).unwrap();
    assert!(listed_text.contains("* owc-main  running"));
    assert!(listed_text.contains("  work  running"));

    let switched = run_cli(&["--data", data_arg, "network", "use", "work"]).await;
    assert!(switched.status.success());

    let selected_status = run_cli(&["--data", data_arg, "status"]).await;
    assert!(selected_status.status.success());
    let selected_text = String::from_utf8(selected_status.stdout).unwrap();
    assert!(selected_text.contains("network work"));
    assert_eq!(peer_line(&selected_text), peer_line(&work_status));

    let stop_work = run_cli(&["--data", data_arg, "peer", "stop"]).await;
    assert!(stop_work.status.success());
    assert!(work_peer.wait().await.unwrap().success());

    let main_still_up = run_cli(&["--data", data_arg, "-n", "owc-main", "status"]).await;
    assert!(main_still_up.status.success());

    let json = run_cli(&["--data", data_arg, "network", "list", "--json"]).await;
    assert!(json.status.success(), "{json:?}");
    let reply: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        reply,
        serde_json::json!({"version":1, "controlProtocol":owc_control::PROTOCOL_VERSION, "networks":[
            {"name":"owc-main","state":"running","networkId":null,"peerId":line_value(&main_status,"peer ").unwrap()},
            {"name":"work","state":"stopped","networkId":null,"peerId":line_value(&work_status,"peer ").unwrap()}
        ]})
    );

    let listed_after = run_cli(&["--data", data_arg, "network", "list"]).await;
    let listed_after_text = String::from_utf8(listed_after.stdout).unwrap();
    assert!(listed_after_text.contains("  owc-main  running"));
    assert!(listed_after_text.contains("* work  stopped"));

    let stop_main = run_cli(&["--data", data_arg, "-n", "owc-main", "peer", "stop"]).await;
    assert!(stop_main.status.success());
    assert!(main_peer.wait().await.unwrap().success());
}

#[tokio::test]
async fn stubbed_commands_parse_and_conflicting_flags_fail_in_clap() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    for args in [
        vec!["--data", data_arg, "stats", "--24h"],
        vec!["--data", data_arg, "remove", "--host", "example.com"],
        vec!["--data", data_arg, "peer", "join", "--code", "1234"],
        vec!["--data", data_arg, "peer", "add"],
        vec!["--data", data_arg, "peer", "list"],
        vec![
            "--data",
            data_arg,
            "peer",
            "offer",
            "--peer",
            "abcd",
            "--storage",
            "500GB",
        ],
        vec!["--data", data_arg, "peer", "leave"],
        vec!["--data", data_arg, "peer", "stop", "--peer", "abcd"],
    ] {
        let output = run_cli(&args).await;
        assert!(!output.status.success(), "{args:?} should fail");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("not built yet"),
            "{args:?} stderr was: {stderr}"
        );
    }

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
        vec!["--data", data_arg, "remove"],
        vec!["--data", data_arg, "remove", "--page", "a", "--host", "b"],
        vec![
            "--data",
            data_arg,
            "peer",
            "join",
            "--address",
            "owc://x",
            "--code",
            "1234",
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

async fn offer(data: &str, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["--data", data, "peer", "offer"];
    args.extend_from_slice(extra);
    run_cli(&args).await
}

#[tokio::test]
async fn an_offer_keeps_what_was_stated_before_and_refuses_what_is_not_a_size() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    std::fs::create_dir_all(network_dir(dir.path(), MAIN_NETWORK)).unwrap();

    assert!(offer(data_arg, &["--memory", "8GB"]).await.status.success());
    assert!(
        offer(
            data_arg,
            &["--bandwidth", "50GB/day", "--asking-members", "3"]
        )
        .await
        .status
        .success()
    );
    let refused = offer(data_arg, &["--storage", "500GiB"]).await;
    assert!(!refused.status.success());

    let shown = String::from_utf8(offer(data_arg, &[]).await.stdout).unwrap();
    assert_eq!(
        shown,
        "storage: not stated\nbandwidth: 50 GB per day\ncores: not stated\nmemory: 8 GB\nasking members: 3\n"
    );
}

#[tokio::test]
async fn cli_peer_start_survives_sighup_and_handles_concurrent_starters() {
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    let peer_dir = network_dir(dir.path(), MAIN_NETWORK);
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
    let failed = run_cli(&["--data", deep.to_str().unwrap(), "peer", "start"]).await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("--data"));
}

#[tokio::test]
async fn cli_status_and_network_list_do_not_hang_on_unresponsive_socket() {
    assert!(run_cli(&["--version"]).await.status.success());
    let dir = short_dir();
    let data_arg = dir.path().to_str().unwrap();
    let peer_dir = network_dir(dir.path(), MAIN_NETWORK);
    fs::create_dir_all(&peer_dir).unwrap();
    owc_membership::PeerKey::load_or_create(&peer_dir).unwrap();
    let listener = ControlListener::bind(&peer_dir).unwrap();
    let holder = tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok(stream) = listener.accept().await {
            kept.push(stream);
        }
    });

    let started = Instant::now();
    let listed = run_cli(&["--data", data_arg, "network", "list"]).await;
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

    let listed = run_cli(&["--data", data_arg, "network", "list", "--json"]).await;
    let reply: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(reply["networks"][0]["state"], "unresponsive");
    holder.abort();
}

fn line_value<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .map(str::trim)
}

async fn wait_for_status_match<F>(data: &Path, network: &str, check: F) -> String
where
    F: Fn(&str) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(15);
    let data_arg = data.to_str().unwrap();
    let mut last = String::new();
    loop {
        let output = run_cli(&["--data", data_arg, "-n", network, "status"]).await;
        if output.status.success() {
            last = String::from_utf8(output.stdout).unwrap();
            if check(&last) {
                return last;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for status match; last:\n{last}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn cli_membership_commands_and_restart_persistence() {
    let dir_a = short_dir();
    let dir_b = short_dir();
    let dir_c = short_dir();
    let data_a = dir_a.path().to_str().unwrap();
    let data_b = dir_b.path().to_str().unwrap();
    let data_c = dir_c.path().to_str().unwrap();

    let created = run_cli(&["--data", data_a, "network", "create", "lab", "--no-start"]).await;
    assert!(created.status.success(), "{created:?}");
    let created_text = String::from_utf8(created.stdout).unwrap();
    let network_id = line_value(&created_text, "network id ").unwrap().to_owned();
    let member_a = line_value(&created_text, "member ").unwrap().to_owned();

    let mut peer_a = Command::new(owc_bin())
        .args([
            "--data",
            data_a,
            "-n",
            "lab",
            "peer",
            "run",
            "--listen",
            "/ip4/127.0.0.1/udp/0/quic-v1",
            "--no-port-map",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let status_a = wait_for_status_match(dir_a.path(), "lab", |text| {
        line_value(text, "listen ").is_some()
    })
    .await;
    assert!(status_a.contains("role owner"), "{status_a}");
    assert!(status_a.contains(&format!("network id {network_id}")));
    assert!(status_a.contains(&format!("member {member_a}")));

    let shown_v1 = run_cli(&["--data", data_a, "-n", "lab", "network", "show"]).await;
    assert!(shown_v1.status.success(), "{shown_v1:?}");
    let shown_v1_text = String::from_utf8(shown_v1.stdout).unwrap();
    assert!(shown_v1_text.contains("version = 1"), "{shown_v1_text}");
    assert!(shown_v1_text.contains("name = lab"), "{shown_v1_text}");

    let edit_file = dir_a.path().join("edit.txt");
    fs::write(&edit_file, "name = lab-v2\ncopies = 2\n").unwrap();
    let edited = run_cli(&[
        "--data",
        data_a,
        "-n",
        "lab",
        "network",
        "edit",
        "--file",
        edit_file.to_str().unwrap(),
        "--yes",
    ])
    .await;
    assert!(edited.status.success(), "{edited:?}");
    let edited_text = String::from_utf8(edited.stdout).unwrap();
    assert!(edited_text.contains("version = 2"), "{edited_text}");
    assert!(edited_text.contains("name = lab-v2"), "{edited_text}");
    assert!(edited_text.contains("copies = 2"), "{edited_text}");

    let solo_step_down = run_cli(&["--data", data_a, "-n", "lab", "member", "step-down"]).await;
    assert!(!solo_step_down.status.success());

    let joined_b = run_cli(&[
        "--data",
        data_b,
        "-n",
        "lab",
        "peer",
        "join",
        "--address",
        "/ip4/30.77.0.11/udp/4001/quic-v1",
        "--network-id",
        &network_id,
        "--note",
        "hello from b",
        "--no-start",
    ])
    .await;
    assert!(joined_b.status.success(), "{joined_b:?}");
    let joined_b_text = String::from_utf8(joined_b.stdout).unwrap();
    assert!(joined_b_text.contains("fetching pages uses this connection's network address"));
    let member_b = line_value(&joined_b_text, "member ").unwrap().to_owned();

    let mut peer_b = Command::new(owc_bin())
        .args([
            "--data",
            data_b,
            "-n",
            "lab",
            "peer",
            "run",
            "--listen",
            "/ip4/127.0.0.1/udp/0/quic-v1",
            "--no-port-map",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status_b = wait_for_status(dir_b.path(), Some("lab")).await;
    assert!(status_b.contains("role pending"), "{status_b}");
    assert!(
        run_cli(&["--data", data_b, "-n", "lab", "peer", "stop"])
            .await
            .status
            .success()
    );
    assert!(peer_b.wait().await.unwrap().success());

    assert!(
        run_cli(&[
            "--data", data_a, "-n", "lab", "member", "approve", &member_b
        ])
        .await
        .status
        .success()
    );
    assert!(
        run_cli(&[
            "--data",
            data_a,
            "-n",
            "lab",
            "member",
            "make-admin",
            &member_b
        ])
        .await
        .status
        .success()
    );
    assert!(
        run_cli(&[
            "--data",
            data_a,
            "-n",
            "lab",
            "member",
            "make-owner",
            &member_b
        ])
        .await
        .status
        .success()
    );
    assert!(
        run_cli(&["--data", data_a, "-n", "lab", "member", "step-down"])
            .await
            .status
            .success()
    );

    let joined_c = run_cli(&[
        "--data",
        data_c,
        "-n",
        "lab",
        "peer",
        "join",
        "--address",
        "/ip4/30.77.0.11/udp/4001/quic-v1",
        "--network-id",
        &network_id,
        "--no-start",
    ])
    .await;
    assert!(joined_c.status.success(), "{joined_c:?}");
    let member_c = line_value(&String::from_utf8(joined_c.stdout).unwrap(), "member ")
        .unwrap()
        .to_owned();
    assert!(
        run_cli(&[
            "--data", data_a, "-n", "lab", "member", "approve", &member_c
        ])
        .await
        .status
        .success()
    );
    assert!(
        run_cli(&["--data", data_a, "-n", "lab", "member", "remove", &member_c])
            .await
            .status
            .success()
    );
    assert!(
        !run_cli(&[
            "--data",
            data_a,
            "-n",
            "lab",
            "member",
            "make-admin",
            &member_c
        ])
        .await
        .status
        .success()
    );

    assert!(
        run_cli(&["--data", data_a, "-n", "lab", "peer", "stop"])
            .await
            .status
            .success()
    );
    assert!(peer_a.wait().await.unwrap().success());

    let mut restarted_a = Command::new(owc_bin())
        .args([
            "--data",
            data_a,
            "-n",
            "lab",
            "peer",
            "run",
            "--listen",
            "/ip4/127.0.0.1/udp/0/quic-v1",
            "--no-port-map",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status_after = wait_for_status(dir_a.path(), Some("lab")).await;
    assert!(status_after.contains("role admin"), "{status_after}");
    let shown_after = run_cli(&["--data", data_a, "-n", "lab", "network", "show"]).await;
    assert!(shown_after.status.success(), "{shown_after:?}");
    let shown_after_text = String::from_utf8(shown_after.stdout).unwrap();
    assert!(
        shown_after_text.contains("version = 5"),
        "{shown_after_text}"
    );
    assert!(
        shown_after_text.contains("name = lab-v2"),
        "{shown_after_text}"
    );
    assert!(
        shown_after_text.contains(&format!("owners = {member_b}")),
        "{shown_after_text}"
    );

    assert!(
        run_cli(&["--data", data_a, "-n", "lab", "peer", "stop"])
            .await
            .status
            .success()
    );
    assert!(restarted_a.wait().await.unwrap().success());
}

#[tokio::test]
async fn stopped_diary_keeps_ids_across_rotation_and_limits_complete_entries() {
    let dir = short_dir();
    let data = dir.path().to_str().unwrap();
    let created = run_cli(&["--data", data, "network", "create", "lab", "--no-start"]).await;
    let text = String::from_utf8(created.stdout).unwrap();
    let folder = network_dir(dir.path(), "lab");
    let newest = folder.join(owc_diary::NEWEST);
    let args = [
        "--data",
        data,
        "--network",
        "lab",
        "peer",
        "diary",
        "--json",
    ];
    fs::write(&newest, "{\"time\":\"a\",\"what\":\"first\"}\n").unwrap();
    let first: serde_json::Value = serde_json::from_slice(&run_cli(&args).await.stdout).unwrap();
    fs::rename(&newest, folder.join(owc_diary::OLDER)).unwrap();
    let lines: String = (0..249)
        .map(|i| {
            format!(
                "{{\"time\":\"b\",\"what\":\"{i}\",\"note\":\"{}\"}}\n",
                "x".repeat(1200)
            )
        })
        .collect();
    fs::write(
        &newest,
        format!("{lines}broken\n{{\"time\":\"c\",\"what\":\"partial\"}}"),
    )
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&run_cli(&args).await.stdout).unwrap();
    assert_eq!(
        reply["networkId"],
        line_value(&text, "network id ").unwrap()
    );
    assert_eq!(reply["peerId"], line_value(&text, "peer ").unwrap());
    let entries = reply["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 250);
    assert_eq!(entries[249], first["entries"][0]);
    for (i, entry) in entries[..249].iter().enumerate() {
        assert_eq!(entry["fields"]["what"], (248 - i).to_string());
    }
    for limit in ["0", "251", "1"] {
        let output = run_cli(&[args.as_slice(), &["--limit", limit]].concat()).await;
        if limit == "1" {
            let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(reply["entries"], serde_json::json!([entries[0]]));
        } else {
            assert!(!output.status.success() && output.stdout.is_empty());
        }
    }
    assert!(!socket_path(&folder).exists());
}
