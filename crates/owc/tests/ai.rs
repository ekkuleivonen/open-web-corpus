#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use owc::ai::{ArchiveKind, ArchiveSpec, ToolKindDecision, classify_tool, ensure_cached_binary};
use owc::daemon::serve;
use owc::network::{Network, Protection};
use owc_control::peer_dir;
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::{ParseLimits, ParseProgram};
use sha2::{Digest, Sha256};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::oneshot;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn parse_program() -> ParseProgram {
    ParseProgram::new(owc_bin(), ParseLimits::default())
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

async fn serve_bytes_once(body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..2 {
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
    format!("http://{addr}/claude-agent-acp.tar.gz")
}

#[test]
fn classify_tool_only_allows_owc_tools() {
    assert_eq!(
        classify_tool("mcp__owc__sql", "owc: sql"),
        ToolKindDecision::ReadOnlyOwc
    );
    assert_eq!(
        classify_tool("mcp__owc__status", "owc: status"),
        ToolKindDecision::ReadOnlyOwc
    );
    assert_eq!(
        classify_tool("mcp__owc__crawl", "owc: crawl"),
        ToolKindDecision::CrawlOwc
    );
    assert_eq!(classify_tool("Bash", "Terminal"), ToolKindDecision::Other);
    assert_eq!(
        classify_tool("mcp__other__sql", "other: sql"),
        ToolKindDecision::Other
    );
}

#[tokio::test]
async fn ai_fails_fast_when_peer_is_stopped() {
    let dir = temp_data_dir();
    let output = Command::new(owc_bin())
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
        serve(daemon_dir, paced_fetcher(&server), parse_program(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(&peer_path, &daemon).await;

    let empty_home = tempfile::tempdir().unwrap();
    let output = Command::new(owc_bin())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "hello"])
        .env("PATH", "")
        .env("HOME", empty_home.path())
        .env_remove("OWC_AI_AGENT")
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
async fn ai_rejects_checksum_mismatch_and_caches_valid_archive() {
    let archive = make_tar_gz("claude-agent-acp", b"#!/bin/sh\nexit 0\n");
    let good_sha = sha256_hex(&archive);
    let url = serve_bytes_once(archive).await;
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir
        .path()
        .join("agents")
        .join("claude-agent-acp")
        .join("test");

    let bad = ensure_cached_binary(
        &cache_dir,
        &ArchiveSpec {
            url: url.clone(),
            sha256: "0".repeat(64),
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::TarGz,
        },
    )
    .await;
    let err = bad.unwrap_err();
    assert!(err.contains("checksum mismatch"), "{err}");
    assert!(!cache_dir.exists());

    let ok = ensure_cached_binary(
        &cache_dir,
        &ArchiveSpec {
            url,
            sha256: good_sha,
            binary_name: "claude-agent-acp".into(),
            kind: ArchiveKind::TarGz,
        },
    )
    .await
    .unwrap();
    assert!(ok.is_file());
}

fn write_mock_acp_script(path: &Path) {
    let script = r####"
import json, os, sys

mode_seen = None
mcp_seen = None
sys_prompt_seen = None
decisions = {}
req_id = 100

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def ask_permission(tool_name, title, raw_input=None):
    global req_id
    req_id += 1
    rid = req_id
    fields = {"name": tool_name, "title": title}
    if raw_input is not None:
        fields["rawInput"] = raw_input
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
            "options": [
                {"optionId": "allow-once", "name": "Yes", "kind": "allow_once"},
                {"optionId": "reject", "name": "No", "kind": "reject_once"},
            ],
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

        decisions["sql"] = ask_permission("mcp__owc__sql", "owc: sql", {"query": "SELECT 1"})
        decisions["status"] = ask_permission("mcp__owc__status", "owc: status", {})
        decisions["crawl"] = ask_permission("mcp__owc__crawl", "owc: crawl", {"pattern": "example.com/*"})
        decisions["bash"] = ask_permission("Bash", "Terminal", {"command": "echo hi"})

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
                        "coverage": {"summary": "1 of 1 peers answered. Coverage: 7 of 7 archived captures."},
                    }),
                },
            },
        })
        summary = json.dumps({
            "mode": mode_seen,
            "mcp_args": mcp_seen[0]["args"] if mcp_seen else [],
            "has_schema": "### `pages`" in json.dumps(sys_prompt_seen or {}),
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
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"####;
    let mut f = fs::File::create(path).unwrap();
    f.write_all(script.as_bytes()).unwrap();
}

#[tokio::test]
async fn ai_wires_mcp_gates_permissions_and_translates_auth_errors() {
    let server = TestServer::start().await;
    let dir = temp_data_dir();
    let peer_path = peer_dir(dir.path());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_dir = peer_path.clone();
    let daemon = tokio::spawn(async move {
        serve(daemon_dir, paced_fetcher(&server), parse_program(), async {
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
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(report["mode"], "default", "{report}");
    assert_eq!(report["has_schema"], true, "{report}");
    let mcp_args = report["mcp_args"].as_array().unwrap();
    assert!(mcp_args.iter().any(|v| v == "mcp"), "{mcp_args:?}");
    assert!(mcp_args.iter().any(|v| v == "--read-only"), "{mcp_args:?}");
    assert_eq!(report["decisions"]["sql"], "allow-once");
    assert_eq!(report["decisions"]["status"], "allow-once");
    assert_eq!(report["decisions"]["crawl"], "reject");
    assert_eq!(report["decisions"]["bash"], "reject");
    assert!(
        stderr.contains("→ sql: SELECT count(*) FROM pages"),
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
    assert_eq!(allow_report["decisions"]["crawl"], "allow-once");
    assert_eq!(allow_report["decisions"]["bash"], "reject");

    let auth_out = Command::new(owc_bin())
        .stdin(Stdio::null())
        .arg("--data")
        .arg(dir.path())
        .args(["ai", "--agent", &agent_cmd, "hello"])
        .env("MOCK_ACP_AUTH_ERROR", "1")
        .output()
        .await
        .unwrap();
    assert!(!auth_out.status.success());
    let auth_err = String::from_utf8_lossy(&auth_out.stderr);
    assert!(auth_err.contains("claude login"), "{auth_err}");

    let _ = shutdown_tx.send(());
    let _ = daemon.await;
}
