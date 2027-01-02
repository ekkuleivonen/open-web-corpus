#![cfg(windows)]

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use owc_browser::{AddressPolicy, BrowserRunner, Browsers, RenderPolicy};
use serde_json::Value;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::Notify;

const RENDER_HOLD_URL_ENV: &str = "OWC_WINDOWS_E2E_RENDER_HOLD_URL";

fn owc_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_owc"))
}

struct PeerGuard {
    data: PathBuf,
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new(owc_bin())
            .arg("--data")
            .arg(&self.data)
            .args(["peer", "stop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn descendant_chrome_pids(root_pid: Pid) -> Vec<Pid> {
    let mut sys = System::new().unwrap();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let processes = sys.processes();
    let mut pids = Vec::new();
    for (&pid, proc_info) in processes {
        let name = proc_info.name().to_string_lossy().to_ascii_lowercase();
        if !name.contains("chrome") {
            continue;
        }
        let mut cursor = proc_info.parent();
        let mut hops = 0;
        while let Some(parent) = cursor {
            if parent == root_pid {
                pids.push(pid);
                break;
            }
            hops += 1;
            if hops > 16 {
                break;
            }
            cursor = processes.get(&parent).and_then(|p| p.parent());
        }
    }
    pids
}

fn surviving_chrome_pids(pids: &[Pid]) -> Vec<Pid> {
    let mut sys = System::new().unwrap();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    pids.iter()
        .copied()
        .filter(|pid| {
            sys.process(*pid).is_some_and(|proc_info| {
                proc_info
                    .name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("chrome")
            })
        })
        .collect()
}

#[tokio::test]
async fn missing_browser_locks_peer_with_plain_reason_and_advice() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let empty_browser = root.path().join("browser-home");
    let empty_archives = root.path().join("browser-archives");
    std::fs::create_dir_all(&empty_browser).unwrap();
    std::fs::create_dir_all(&empty_archives).unwrap();

    let created = Command::new(owc_bin())
        .arg("--data")
        .arg(&data)
        .args(["network", "create", "--solo", "--yes"])
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_BROWSER_HOME", &empty_browser)
        .env("OWC_BROWSER_ARCHIVES", &empty_archives)
        .output()
        .await
        .unwrap();
    assert!(
        created.status.success(),
        "solo create failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );
    let _guard = PeerGuard { data: data.clone() };

    let deadline = Instant::now() + Duration::from_secs(30);
    let locked = loop {
        let output = Command::new(owc_bin())
            .arg("--data")
            .arg(&data)
            .args(["status", "--json"])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        if json["peer"]["lock"]["reason"].as_str() == Some("browserBroken") {
            break json;
        }
        assert!(
            Instant::now() < deadline,
            "peer did not lock as browserBroken within 30s; last status: {json}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(locked["peer"]["complete"], Value::Bool(false));
    assert_eq!(
        locked["peer"]["lock"]["title"].as_str(),
        Some("Browser missing or broken")
    );

    let crawl = Command::new(owc_bin())
        .arg("--data")
        .arg(&data)
        .args(["crawl", "https://example.com/", "--limit", "1"])
        .output()
        .await
        .unwrap();
    assert!(!crawl.status.success());
    let stderr = String::from_utf8_lossy(&crawl.stderr);
    assert!(
        stderr.contains("Browser missing or broken") && stderr.contains("owc browser install"),
        "expected plain browserBroken reason and fix, got:\n{stderr}"
    );
}

#[tokio::test]
async fn killed_renderer_leaves_zero_orphaned_chrome_processes() {
    if let Ok(url) = std::env::var(RENDER_HOLD_URL_ENV) {
        let data = tempfile::tempdir().unwrap();
        let policy = RenderPolicy {
            address_policy: AddressPolicy::AllowLoopback,
            restrict_connect_ports: false,
            navigation_timeout: Duration::from_secs(60),
            render_cap: Duration::from_secs(60),
            ..RenderPolicy::default()
        };
        let runner = BrowserRunner::new(Browsers::new(data.path()), policy);
        let _ = runner.render(&url).await;
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connected = Arc::new(Notify::new());
    let connected_server = Arc::clone(&connected);
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            connected_server.notify_one();
            held.push(stream);
        }
    });

    let exe = std::env::current_exe().unwrap();
    let mut helper = Command::new(exe)
        .env(RENDER_HOLD_URL_ENV, format!("http://{addr}/"))
        .args([
            "--exact",
            "killed_renderer_leaves_zero_orphaned_chrome_processes",
            "--nocapture",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let helper_pid = Pid::from_u32(helper.id().expect("helper pid"));

    tokio::time::timeout(Duration::from_secs(30), connected.notified())
        .await
        .expect("chrome did not connect to holding test server within 30s");

    let chrome_pids = descendant_chrome_pids(helper_pid);
    assert!(
        !chrome_pids.is_empty(),
        "expected at least one chrome-headless-shell descendant under helper pid {helper_pid}"
    );

    helper.kill().await.unwrap();
    let _ = helper.wait().await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = surviving_chrome_pids(&chrome_pids);
        if remaining.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "orphaned chrome processes remained after killing helper: {remaining:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    server.abort();
}

#[tokio::test]
async fn solo_peer_doctor_and_status_succeed_on_windows() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");

    let created = Command::new(owc_bin())
        .arg("--data")
        .arg(&data)
        .args(["network", "create", "--solo", "--yes"])
        .env("OWC_DIRECT_ONLY", "1")
        .output()
        .await
        .unwrap();
    assert!(
        created.status.success(),
        "solo create failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );
    let _guard = PeerGuard { data: data.clone() };

    let status = Command::new(owc_bin())
        .arg("--data")
        .arg(&data)
        .args(["status", "--json"])
        .output()
        .await
        .unwrap();
    assert!(
        status.status.success(),
        "owc status failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["peer"]["solo"], Value::Bool(true));

    let doctor = Command::new(owc_bin())
        .arg("--data")
        .arg(&data)
        .args(["doctor", "--json"])
        .output()
        .await
        .unwrap();
    assert!(
        doctor.status.success(),
        "owc doctor failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&doctor.stdout),
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert!(
        report["problems"].as_array().is_some_and(Vec::is_empty),
        "expected healthy doctor report, got: {report}"
    );
}
