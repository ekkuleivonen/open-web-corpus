#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::fs;
use std::io::{Cursor, Write};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use owc::ai::{
    ArchiveKind, ArchiveSpec, ToolKindDecision, classify_tool, ensure_cached_binary,
    safe_relative_path,
};
use owc::daemon::serve;
use owc::network::{Network, Protection};
use owc_control::peer_dir;
use owc_fetcher::{Fetcher, Limits, Pace};
use sha2::{Digest, Sha256};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::oneshot;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn temp_data_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let peer = peer_dir(dir.path());
    fs::create_dir_all(&peer).unwrap();
    Network::create(None, Protection::default())
        .unwrap()
        .initialise(&peer)
        .unwrap();
    dir
}

fn paced_fetcher(server: &TestServer) -> Fetcher<TestLookup, OnlyThis> {
    Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        Pace {
            interval: Duration::from_millis(10),
            longest_wait: Duration::from_secs(2),
        },
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn make_tar_gz(binary_name: &str, contents: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut tar = tar::Builder::new(&mut encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, binary_name, contents).unwrap();
        tar.finish().unwrap();
    }
    encoder.finish().unwrap()
}

fn make_zip(binary_name: &str, contents: &[u8]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        writer.start_file(binary_name, options).unwrap();
        writer.write_all(contents).unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

async fn serve_bytes(body: Vec<u8>, times: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..times {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.shutdown().await;
        }
    });
    format!("http://{addr}/archive")
}

#[test]
fn classify_tool_requires_exact_owc_names() {
    assert_eq!(
        classify_tool("mcp__owc__sql"),
        ToolKindDecision::ReadOnlyOwc
    );
    assert_eq!(
        classify_tool("mcp__owc__status"),
        ToolKindDecision::ReadOnlyOwc
    );
    assert_eq!(
        classify_tool("mcp__owc__visualize"),
        ToolKindDecision::ReadOnlyOwc
    );
    assert_eq!(classify_tool("mcp__owc__crawl"), ToolKindDecision::CrawlOwc);
    assert_eq!(
        classify_tool("mcp__owc__save_view"),
        ToolKindDecision::ViewOwc
    );
    assert_eq!(
        classify_tool("mcp__owc__delete_view"),
        ToolKindDecision::ViewOwc
    );
    assert_eq!(classify_tool("Bash"), ToolKindDecision::Other);
    assert_eq!(classify_tool("owc: sql"), ToolKindDecision::Other);
    assert_eq!(classify_tool("mcp__other__sql"), ToolKindDecision::Other);
    assert_eq!(
        classify_tool("mcp__owc__other__status"),
        ToolKindDecision::Other
    );
    assert_eq!(classify_tool(""), ToolKindDecision::Other);
}

#[test]
fn safe_relative_path_rejects_traversal() {
    assert!(safe_relative_path(Path::new("../evil")).is_err());
    assert!(safe_relative_path(Path::new("/etc/passwd")).is_err());
    assert!(safe_relative_path(Path::new("a/../b")).is_err());
    assert!(safe_relative_path(Path::new("")).is_err());
    assert_eq!(
        safe_relative_path(Path::new("./claude-agent-acp")).unwrap(),
        Path::new("claude-agent-acp")
    );
}

#[tokio::test]
async fn ai_fails_fast_when_peer_is_stopped() {
    let dir = temp_data_dir();
    let output = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "how many pages?"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("peer is not running"), "{stderr}");
}

#[tokio::test]
async fn ai_fails_cleanly_when_no_harness_is_installed() {
    let server = TestServer::start().await;
    let dir = temp_data_dir();
    let peer_path = peer_dir(dir.path());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_dir = peer_path.clone();
    let daemon = tokio::spawn(async move {
        serve(daemon_dir, paced_fetcher(&server), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(&peer_path, &daemon).await;

    let empty_home = tempfile::tempdir().unwrap();
    let output = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "hello"])
        .env("PATH", "")
        .env("HOME", empty_home.path())
        .env_remove("OWC_AI_AGENT")
        .env_remove("GEMINI_API_KEY")
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no supported AI harness found"), "{stderr}");

    let _ = shutdown_tx.send(());
    let _ = daemon.await;
}

#[tokio::test]
async fn ai_rejects_checksum_mismatch_and_caches_tar_gz_and_zip() {
    let tar_bytes = make_tar_gz("claude-agent-acp", b"#!/bin/sh\nexit 0\n");
    let tar_sha = sha256_hex(&tar_bytes);
    let tar_url = serve_bytes(tar_bytes, 2).await;
    let dir = tempfile::tempdir().unwrap();
    let tar_cache = dir.path().join("agents").join("tar-test");

    let bad = ensure_cached_binary(
        &tar_cache,
        &ArchiveSpec {
            url: tar_url.clone(),
            sha256: "0".repeat(64),
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::TarGz,
        },
    )
    .await;
    assert!(bad.unwrap_err().contains("checksum mismatch"));
    assert!(!tar_cache.exists());

    let ok = ensure_cached_binary(
        &tar_cache,
        &ArchiveSpec {
            url: tar_url,
            sha256: tar_sha,
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::TarGz,
        },
    )
    .await
    .unwrap();
    assert!(ok.is_file());

    let zip_bytes = make_zip("claude-agent-acp", b"#!/bin/sh\nexit 0\n");
    let zip_sha = sha256_hex(&zip_bytes);
    let zip_url = serve_bytes(zip_bytes, 1).await;
    let zip_cache = dir.path().join("agents").join("zip-test");
    let zip_bin = ensure_cached_binary(
        &zip_cache,
        &ArchiveSpec {
            url: zip_url,
            sha256: zip_sha,
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::Zip,
        },
    )
    .await
    .unwrap();
    assert!(zip_bin.is_file());

    let symlink_cache = dir.path().join("agents").join("sym-test");
    fs::create_dir_all(&symlink_cache).unwrap();
    symlink(&zip_bin, symlink_cache.join("claude-agent-acp")).unwrap();
    let sym_err = ensure_cached_binary(
        &symlink_cache,
        &ArchiveSpec {
            url: "http://127.0.0.1:1/unreachable".into(),
            sha256: "0".repeat(64),
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::Zip,
        },
    )
    .await;
    assert!(sym_err.is_err());
}

fn write_mock_acp_script(path: &Path) {
    let script = r####"
import json, os, sys

mode_seen = None
mcp_seen = None
cwd_seen = None
sys_prompt_seen = None
decisions = {}
req_id = 100

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def ask_permission(tool_name, title, options=None):
    global req_id
    req_id += 1
    rid = req_id
    fields = {"title": title}
    if tool_name is not None:
        fields["name"] = tool_name
    if options is None:
        options = [
            {"optionId": "allow-once", "name": "Yes", "kind": "allow_once"},
            {"optionId": "reject", "name": "No", "kind": "reject_once"},
        ]
    send({
        "jsonrpc": "2.0",
        "id": rid,
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {
                "toolCallId": f"tc-{rid}",
                **fields,
            },
            "options": options,
        },
    })
    while True:
        line = sys.stdin.readline()
        if not line:
            sys.exit(1)
        msg = json.loads(line)
        if msg.get("id") == rid:
            outcome = msg["result"]["outcome"]
            return outcome.get("optionId", outcome.get("outcome"))

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "mock-claude", "version": "0.1"},
                "agentCapabilities": {
                    "sessionCapabilities": {
                        "systemPrompt": {"mode": {"override": {}}}
                    }
                },
            },
        })
    elif method == "session/new":
        params = msg["params"]
        mcp_seen = params.get("mcpServers", [])
        cwd_seen = params.get("cwd")
        sys_prompt_seen = params.get("systemPrompt")
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": "s1",
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [
                        {"id": "auto", "name": "Auto"},
                        {"id": "default", "name": "Manual"},
                    ],
                },
            },
        })
    elif method == "session/set_mode":
        if os.environ.get("MOCK_ACP_FAIL_MODE") == "1":
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "error": {"code": -32603, "message": "mode switch refused"},
            })
            continue
        mode_seen = msg["params"]["modeId"]
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/prompt":
        if os.environ.get("MOCK_ACP_AUTH_ERROR") == "1":
            send({
                "jsonrpc": "2.0",
                "id": mid,
                "error": {"code": -32000, "message": "Authentication required"},
            })
            continue

        decisions["sql"] = ask_permission("mcp__owc__sql", "owc: sql")
        decisions["status"] = ask_permission("mcp__owc__status", "owc: status")
        decisions["visualize"] = ask_permission("mcp__owc__visualize", "owc: visualize")
        decisions["crawl"] = ask_permission("mcp__owc__crawl", "owc: crawl")
        decisions["save_view"] = ask_permission("mcp__owc__save_view", "owc: save_view")
        decisions["delete_view"] = ask_permission("mcp__owc__delete_view", "owc: delete_view")
        decisions["bash_titled_sql"] = ask_permission("Bash", "owc: sql")
        decisions["other_mcp_titled_status"] = ask_permission("mcp__other__sql", "owc: status")
        decisions["missing_name_titled_sql"] = ask_permission(None, "owc: sql")
        decisions["allow_always_only"] = ask_permission(
            "mcp__owc__sql",
            "owc: sql",
            [{"optionId": "allow-always", "name": "Always", "kind": "allow_always"}],
        )

        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "INTERMEDIATE_NARRATION"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-sql",
                    "title": "owc: sql",
                    "name": "mcp__owc__sql",
                    "kind": "other",
                    "status": "pending",
                    "rawInput": {"query": "SELECT count(*) FROM pages WHERE site = 'wikipedia.org'"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-sql",
                    "status": "completed",
                    "rawOutput": json.dumps({
                        "total_rows": 1,
                        "truncated": False,
                        "coverage": {"summary": "1 of 1 expected replies answered. Coverage: 7 of 7 archived captures."},
                    }),
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-viz",
                    "title": "owc: visualize",
                    "name": "mcp__owc__visualize",
                    "kind": "other",
                    "status": "pending",
                    "rawInput": {"title": "Pages by site", "kind": "chart"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-viz",
                    "status": "completed",
                    "rawOutput": json.dumps({
                        "total_rows": 3,
                        "coverage": {"summary": "1 of 1 expected replies answered. Coverage: 7 of 7 archived captures."},
                    }),
                },
            },
        })
        summary = json.dumps({
            "mode": mode_seen,
            "cwd": cwd_seen,
            "mcp_args": mcp_seen[0]["args"] if mcp_seen else [],
            "has_schema": "### `pages`" in json.dumps(sys_prompt_seen or {}),
            "has_views": "## Fleet views (views.*)" in json.dumps(sys_prompt_seen or {}),
            "decisions": decisions,
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": summary},
                },
            },
        })
        stop_reason = os.environ.get("MOCK_ACP_STOP_REASON", "end_turn")
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": stop_reason}})
"####;
    let mut f = fs::File::create(path).unwrap();
    f.write_all(script.as_bytes()).unwrap();
}

#[tokio::test]
async fn ai_wires_mcp_gates_permissions_checks_stop_reason_and_isolates_cwd() {
    let server = TestServer::start().await;
    let dir = temp_data_dir();
    let peer_path = peer_dir(dir.path());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_dir = peer_path.clone();
    let daemon = tokio::spawn(async move {
        serve(daemon_dir, paced_fetcher(&server), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(&peer_path, &daemon).await;

    let script_path = dir.path().join("mock_claude_acp.py");
    write_mock_acp_script(&script_path);
    let agent_cmd = format!("python3 {}", script_path.display());

    let output = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args([
            "ai",
            "--agent",
            &agent_cmd,
            "how many Wikipedia pages do we have?",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains("INTERMEDIATE_NARRATION"), "{stdout}");
    assert!(stderr.contains("INTERMEDIATE_NARRATION"), "{stderr}");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(report["mode"], "default", "{report}");
    assert_eq!(
        report["cwd"],
        dir.path()
            .join("agents")
            .join("workspace")
            .to_str()
            .unwrap()
    );
    assert_eq!(report["has_schema"], true, "{report}");
    assert_eq!(report["has_views"], true, "{report}");
    let mcp_args = report["mcp_args"].as_array().unwrap();
    assert!(mcp_args.iter().any(|v| v == "mcp"), "{mcp_args:?}");
    assert!(mcp_args.iter().any(|v| v == "--read-only"), "{mcp_args:?}");
    assert_eq!(report["decisions"]["sql"], "allow-once");
    assert_eq!(report["decisions"]["status"], "allow-once");
    assert_eq!(report["decisions"]["visualize"], "allow-once");
    assert_eq!(report["decisions"]["crawl"], "reject");
    assert_eq!(report["decisions"]["save_view"], "reject");
    assert_eq!(report["decisions"]["delete_view"], "reject");
    assert_eq!(report["decisions"]["bash_titled_sql"], "reject");
    assert_eq!(report["decisions"]["other_mcp_titled_status"], "reject");
    assert_eq!(report["decisions"]["missing_name_titled_sql"], "reject");
    assert_eq!(report["decisions"]["allow_always_only"], "cancelled");
    assert!(
        stderr.contains("→ sql: SELECT count(*) FROM pages"),
        "{stderr}"
    );
    assert!(
        stderr.contains("→ visualize (chart): Pages by site"),
        "{stderr}"
    );
    assert!(
        stderr.contains("3 rows · 1 of 1 expected replies answered"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Coverage: 7 of 7 archived captures"),
        "{stderr}"
    );

    let allow_out = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args([
            "ai",
            "--agent",
            &agent_cmd,
            "--allow-crawl",
            "crawl example.com",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        allow_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&allow_out.stderr)
    );
    let allow_report: serde_json::Value =
        serde_json::from_str(String::from_utf8(allow_out.stdout).unwrap().trim()).unwrap();
    let allow_mcp_args = allow_report["mcp_args"].as_array().unwrap();
    assert!(
        !allow_mcp_args.iter().any(|v| v == "--read-only"),
        "{allow_mcp_args:?}"
    );
    assert!(
        allow_mcp_args.iter().any(|v| v == "--no-views"),
        "{allow_mcp_args:?}"
    );
    assert!(
        !allow_mcp_args.iter().any(|v| v == "--no-crawl"),
        "{allow_mcp_args:?}"
    );
    assert_eq!(allow_report["decisions"]["crawl"], "allow-once");
    assert_eq!(allow_report["decisions"]["save_view"], "reject");
    assert_eq!(allow_report["decisions"]["delete_view"], "reject");
    assert_eq!(allow_report["decisions"]["bash_titled_sql"], "reject");

    let allow_views_out = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", &agent_cmd, "--allow-views", "save a view"])
        .output()
        .await
        .unwrap();
    assert!(
        allow_views_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&allow_views_out.stderr)
    );
    let allow_views_report: serde_json::Value =
        serde_json::from_str(String::from_utf8(allow_views_out.stdout).unwrap().trim()).unwrap();
    let allow_views_mcp_args = allow_views_report["mcp_args"].as_array().unwrap();
    assert!(
        !allow_views_mcp_args.iter().any(|v| v == "--read-only"),
        "{allow_views_mcp_args:?}"
    );
    assert!(
        allow_views_mcp_args.iter().any(|v| v == "--no-crawl"),
        "{allow_views_mcp_args:?}"
    );
    assert!(
        !allow_views_mcp_args.iter().any(|v| v == "--no-views"),
        "{allow_views_mcp_args:?}"
    );
    assert_eq!(allow_views_report["decisions"]["crawl"], "reject");
    assert_eq!(allow_views_report["decisions"]["save_view"], "allow-once");
    assert_eq!(allow_views_report["decisions"]["delete_view"], "allow-once");
    assert_eq!(allow_views_report["decisions"]["bash_titled_sql"], "reject");

    let allow_both_out = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args([
            "ai",
            "--agent",
            &agent_cmd,
            "--allow-crawl",
            "--allow-views",
            "crawl and save view",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        allow_both_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&allow_both_out.stderr)
    );
    let allow_both_report: serde_json::Value =
        serde_json::from_str(String::from_utf8(allow_both_out.stdout).unwrap().trim()).unwrap();
    let allow_both_mcp_args = allow_both_report["mcp_args"].as_array().unwrap();
    assert!(
        !allow_both_mcp_args
            .iter()
            .any(|v| v == "--read-only" || v == "--no-crawl" || v == "--no-views"),
        "{allow_both_mcp_args:?}"
    );
    assert_eq!(allow_both_report["decisions"]["crawl"], "allow-once");
    assert_eq!(allow_both_report["decisions"]["save_view"], "allow-once");
    assert_eq!(allow_both_report["decisions"]["delete_view"], "allow-once");

    let mode_fail = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", &agent_cmd, "hello"])
        .env("MOCK_ACP_FAIL_MODE", "1")
        .output()
        .await
        .unwrap();
    assert!(!mode_fail.status.success());

    let truncated_turn = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", &agent_cmd, "hello"])
        .env("MOCK_ACP_STOP_REASON", "max_tokens")
        .output()
        .await
        .unwrap();
    assert!(!truncated_turn.status.success());
    assert!(String::from_utf8_lossy(&truncated_turn.stdout).is_empty());
    assert!(
        String::from_utf8_lossy(&truncated_turn.stderr).contains("stopped early"),
        "{}",
        String::from_utf8_lossy(&truncated_turn.stderr)
    );

    let json_claude_cfg = serde_json::json!({
        "command": "python3",
        "args": [script_path.display().to_string()],
        "env": {"SECRET_API_KEY": "sk-super-secret-value"}
    })
    .to_string();
    let auth_out = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", &json_claude_cfg, "hello"])
        .env("MOCK_ACP_AUTH_ERROR", "1")
        .output()
        .await
        .unwrap();
    assert!(!auth_out.status.success());
    let auth_err = String::from_utf8_lossy(&auth_out.stderr);
    assert!(!auth_err.contains("sk-super-secret-value"), "{auth_err}");
    assert!(auth_err.contains("requires sign-in"), "{auth_err}");

    let claude_bin = dir.path().join("mock-claude-acp");
    fs::write(
        &claude_bin,
        format!("#!/bin/sh\nexec python3 {}\n", script_path.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&claude_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let claude_auth = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", claude_bin.to_str().unwrap(), "hello"])
        .env("MOCK_ACP_AUTH_ERROR", "1")
        .output()
        .await
        .unwrap();
    assert!(!claude_auth.status.success());
    let claude_auth_err = String::from_utf8_lossy(&claude_auth.stderr);
    assert!(
        claude_auth_err.contains("claude auth login"),
        "{claude_auth_err}"
    );

    let _ = shutdown_tx.send(());
    let _ = daemon.await;
}
