use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use owc_ai::{
    ANTIGRAVITY_ACP_VERSION, ANTIGRAVITY_HARNESS_ID, AgentSession, ArchiveKind, CLAUDE_ACP_VERSION,
    CLAUDE_HARNESS_ID, CODEX_ACP_VERSION, CODEX_HARNESS_ID, OVERRIDE_HARNESS_ID,
    SCHEMA_RESOURCE_URI, SessionConfig, SessionEvent, StopReason, ToolCallStatus, ToolKindDecision,
    ToolPolicy, ai_instructions, antigravity_acp_spec, classify_tool, detect_harnesses,
    extract_output_text, format_acp_error, mcp_instructions, normalize_owc_tool_name,
    schema_tables,
};
use tokio::sync::mpsc::UnboundedReceiver;

fn write_multi_turn_mock_agent(path: &Path) {
    let script = r####"
import json, sys, threading, queue

in_q = queue.Queue()

def reader():
    for line in sys.stdin:
        line = line.strip()
        if line:
            in_q.put(json.loads(line))
    in_q.put(None)

threading.Thread(target=reader, daemon=True).start()

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

req_id = 500

def ask_permission(tool_name, raw_input):
    global req_id
    req_id += 1
    rid = req_id
    send({
        "jsonrpc": "2.0",
        "id": rid,
        "method": "session/request_permission",
        "params": {
            "sessionId": "sess-multi-1",
            "toolCall": {
                "toolCallId": f"tc-{rid}",
                "title": tool_name,
                "name": tool_name,
                "rawInput": raw_input,
            },
            "options": [
                {"optionId": "allow-once", "name": "Yes", "kind": "allow_once"},
                {"optionId": "reject", "name": "No", "kind": "reject_once"},
            ],
        },
    })
    while True:
        msg = in_q.get()
        if msg is None:
            sys.exit(0)
        if msg.get("id") == rid:
            outcome = msg["result"]["outcome"]
            return outcome.get("optionId", outcome.get("outcome"))
        if msg.get("method") == "session/cancel":
            return "cancelled_by_notification"

turn = 0

while True:
    msg = in_q.get()
    if msg is None:
        break
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "mock-multi", "version": "0.1"},
                "agentCapabilities": {"sessionCapabilities": {}},
            },
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {"sessionId": "sess-multi-1"},
        })
    elif method == "session/prompt":
        turn += 1
        sid = msg["params"]["sessionId"]
        prompt_text = msg["params"]["prompt"][0]["text"]
        if prompt_text == "WAIT_FOR_CANCEL":
            crawl_decision = ask_permission("mcp__owc__crawl", {"pattern": "slow.test/*"})
            got_cancel = (crawl_decision == "cancelled_by_notification")
            if not got_cancel:
                while True:
                    next_msg = in_q.get()
                    if next_msg is None:
                        sys.exit(0)
                    if next_msg.get("method") == "session/cancel":
                        got_cancel = True
                        break
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {
                            "type": "text",
                            "text": json.dumps({
                                "turn": turn,
                                "crawl": crawl_decision,
                                "cancelled": got_cancel,
                            }),
                        },
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
            continue

        decisions = {
            "sql": ask_permission("mcp__owc__sql", {"query": "SELECT 1"}),
            "visualize": ask_permission("mcp__owc__visualize", {"kind": "bar"}),
            "bash": ask_permission("Bash", {"cmd": "ls"}),
            "crawl": ask_permission("mcp__owc__crawl", {"pattern": "example.test/*", "limit": 5}),
        }
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": f"tc-vis-{turn}",
                    "title": "owc: visualize",
                    "name": "mcp__owc__visualize",
                    "kind": "other",
                    "status": "pending",
                    "rawInput": {"kind": "bar"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": f"tc-vis-{turn}",
                    "status": "completed",
                    "content": [{
                        "type": "content",
                        "content": {"type": "text", "text": "{\"chart\":\"bar\"}"},
                    }],
                },
            },
        })
        payload = json.dumps({
            "turn": turn,
            "session_id": sid,
            "prompt": prompt_text,
            "decisions": decisions,
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": payload},
                },
            },
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"####;
    let mut file = fs::File::create(path).unwrap();
    file.write_all(script.as_bytes()).unwrap();
}

async fn next_event(rx: &mut UnboundedReceiver<SessionEvent>) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timed out waiting for session event")
        .expect("event channel closed unexpectedly")
}

#[test]
fn classify_tool_allows_visualize_as_read_only() {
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
    assert_eq!(classify_tool("Bash"), ToolKindDecision::Other);
    assert_eq!(
        classify_tool("mcp__other__visualize"),
        ToolKindDecision::Other
    );
}

#[test]
fn detect_harnesses_reports_cached_claude_and_redacted_override() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir
        .path()
        .join("agents")
        .join("claude-agent-acp")
        .join(CLAUDE_ACP_VERSION);
    fs::create_dir_all(&cache_dir).unwrap();
    let binary = cache_dir.join("claude-agent-acp");
    fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

    let secret_override = serde_json::json!({
        "command": "python3",
        "args": ["agent.py"],
        "env": {"API_KEY": "sk-never-leak"}
    })
    .to_string();

    let found = detect_harnesses(dir.path(), Some(&secret_override));
    assert_eq!(found.len(), 4);
    assert_eq!(found[0].id, OVERRIDE_HARNESS_ID);
    assert_eq!(found[0].display_name, "python3");
    assert!(found[0].available);
    assert!(!found[0].needs_download);
    assert!(!found[0].is_claude);
    assert!(!found[0].detail.contains("sk-never-leak"));

    assert_eq!(found[1].id, CLAUDE_HARNESS_ID);
    assert_eq!(found[1].display_name, "Claude Code");
    assert!(found[1].available);
    assert!(!found[1].needs_download);
    assert!(found[1].is_claude);

    assert_eq!(found[2].id, CODEX_HARNESS_ID);
    assert_eq!(found[2].display_name, "Codex");
    assert!(!found[2].is_claude);

    assert_eq!(found[3].id, ANTIGRAVITY_HARNESS_ID);
    assert_eq!(found[3].display_name, "Antigravity");
    assert!(!found[3].is_claude);
}

#[test]
fn normalize_owc_tool_name_handles_harness_variants_and_rejects_unqualified_names() {
    for variant in [
        "mcp__owc__sql",
        "mcp_owc_sql",
        "mcp:owc:sql",
        "mcp/owc/sql",
        "owc__sql",
        "owc/sql",
        "owc:sql",
        "owc.sql",
    ] {
        assert_eq!(normalize_owc_tool_name(variant), "mcp__owc__sql");
        assert_eq!(classify_tool(variant), ToolKindDecision::ReadOnlyOwc);
    }
    assert_eq!(normalize_owc_tool_name("owc/status"), "mcp__owc__status");
    assert_eq!(
        normalize_owc_tool_name("owc:visualize"),
        "mcp__owc__visualize"
    );
    assert_eq!(normalize_owc_tool_name("owc__crawl"), "mcp__owc__crawl");
    assert_eq!(classify_tool("owc/crawl"), ToolKindDecision::CrawlOwc);

    assert_eq!(normalize_owc_tool_name("owc: sql"), "owc: sql");
    assert_eq!(classify_tool("owc: sql"), ToolKindDecision::Other);
    assert_eq!(normalize_owc_tool_name("sql"), "sql");
    assert_eq!(classify_tool("sql"), ToolKindDecision::Other);
    assert_eq!(
        normalize_owc_tool_name("mcp__other__sql"),
        "mcp__other__sql"
    );
    assert_eq!(classify_tool("mcp__other__sql"), ToolKindDecision::Other);
    assert_eq!(normalize_owc_tool_name("owc/exec"), "owc/exec");
    assert_eq!(classify_tool("owc/exec"), ToolKindDecision::Other);
}

#[test]
fn antigravity_spec_and_cached_detection_match_registry_release() {
    assert_eq!(ANTIGRAVITY_ACP_VERSION, "1.5.32");
    assert_eq!(CODEX_ACP_VERSION, "2.16.1");
    if let Some(spec) = antigravity_acp_spec() {
        assert!(spec.url.contains(ANTIGRAVITY_ACP_VERSION));
        assert_eq!(spec.binary_name, "antigravity");
        assert_eq!(spec.kind, ArchiveKind::TarGz);
        assert_eq!(spec.sha256.len(), 64);
    }

    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir
        .path()
        .join("agents")
        .join("antigravity-acp")
        .join(ANTIGRAVITY_ACP_VERSION);
    fs::create_dir_all(&cache_dir).unwrap();
    let binary = cache_dir.join("antigravity");
    fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

    let found = detect_harnesses(dir.path(), None);
    let agy = found
        .iter()
        .find(|h| h.id == ANTIGRAVITY_HARNESS_ID)
        .expect("expected antigravity harness");
    assert!(agy.available);
    assert!(!agy.needs_download);
    assert!(!agy.is_claude);
    assert_eq!(agy.detail, "Ready");
}

#[test]
fn format_acp_error_gives_harness_specific_sign_in_guidance() {
    let auth_err = agent_client_protocol::Error::new(-32000, "Authentication required");
    assert!(format_acp_error(&auth_err, CLAUDE_HARNESS_ID).contains("claude auth login"));
    assert!(format_acp_error(&auth_err, CODEX_HARNESS_ID).contains("codex login"));
    assert!(format_acp_error(&auth_err, CODEX_HARNESS_ID).contains("OPENAI_API_KEY"));
    assert!(format_acp_error(&auth_err, ANTIGRAVITY_HARNESS_ID).contains("agy login"));
    assert!(format_acp_error(&auth_err, ANTIGRAVITY_HARNESS_ID).contains("GEMINI_API_KEY"));
    assert!(format_acp_error(&auth_err, OVERRIDE_HARNESS_ID).contains("requires sign-in"));

    let other_err = agent_client_protocol::Error::new(-32603, "internal failure");
    assert!(format_acp_error(&other_err, CODEX_HARNESS_ID).contains("internal failure"));
}

#[test]
fn extract_output_text_unwraps_codex_mcp_result_and_error_envelopes() {
    let ok_output = serde_json::json!({
        "result": {
            "content": [{"type": "text", "text": "{\"kind\":\"table\",\"total_rows\":1}"}],
            "structuredContent": null,
            "_meta": null
        },
        "error": null
    });
    assert_eq!(
        extract_output_text(Some(&ok_output), None).as_deref(),
        Some("{\"kind\":\"table\",\"total_rows\":1}")
    );

    let err_output = serde_json::json!({
        "result": null,
        "error": {"message": "user cancelled MCP tool call"}
    });
    assert_eq!(
        extract_output_text(Some(&err_output), None).as_deref(),
        Some("user cancelled MCP tool call")
    );
}

#[tokio::test]
async fn codex_style_wrapped_mcp_calls_and_id_only_permissions_work() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("mock_codex_acp.py");
    let script = r####"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

mode_seen = None

while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    msg = json.loads(raw)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "mock-codex", "version": "0.1"},
                "agentCapabilities": {"sessionCapabilities": {}},
            },
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": "codex-1",
                "modes": {
                    "currentModeId": "agent",
                    "availableModes": [
                        {"id": "read-only", "name": "Read-only"},
                        {"id": "agent", "name": "Auto review"},
                    ],
                },
            },
        })
    elif method == "session/set_mode":
        mode_seen = msg["params"]["modeId"]
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/prompt":
        sid = msg["params"]["sessionId"]
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "exec-viz",
                    "title": "owc: visualize",
                    "kind": "other",
                    "status": "pending",
                    "_meta": {"is_mcp_tool_call": True},
                    "rawInput": {
                        "server": "owc",
                        "tool": "visualize",
                        "arguments": {"kind": "table", "title": "Pages"},
                    },
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "exec-viz",
                    "status": "completed",
                    "rawOutput": {
                        "result": {
                            "content": [{"type": "text", "text": "{\"title\":\"Pages\",\"kind\":\"table\"}"}],
                            "structuredContent": None,
                            "_meta": None,
                        },
                        "error": None,
                    },
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "exec-crawl",
                    "title": "owc: crawl",
                    "kind": "other",
                    "status": "pending",
                    "_meta": {"is_mcp_tool_call": True},
                    "rawInput": {
                        "server": "owc",
                        "tool": "crawl",
                        "arguments": {"pattern": "example.test/*", "limit": 2},
                    },
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "id": 901,
            "method": "session/request_permission",
            "params": {
                "sessionId": sid,
                "toolCall": {"toolCallId": "exec-crawl"},
                "options": [
                    {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "cancel", "name": "Cancel", "kind": "reject_once"},
                ],
            },
        })
        reply = json.loads(sys.stdin.readline())
        crawl_outcome = reply["result"]["outcome"].get("optionId")
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": json.dumps({"mode": mode_seen, "crawl": crawl_outcome}),
                    },
                },
            },
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"####;
    fs::write(&script_path, script).unwrap();
    let agent_cmd = format!("python3 {}", script_path.display());

    let (session, mut events) = AgentSession::start(SessionConfig {
        data_dir: dir.path().to_path_buf(),
        agent_override: Some(agent_cmd),
        owc_exe: Path::new("/bin/true").to_path_buf(),
        mcp_args: vec!["mcp".into()],
        instructions: "SYS".into(),
        crawl_policy: ToolPolicy::AskUser,
        view_policy: ToolPolicy::AskUser,
    })
    .await
    .unwrap();

    assert!(matches!(
        next_event(&mut events).await,
        SessionEvent::Ready { .. }
    ));
    session.send_prompt("go".into()).unwrap();

    let mut saw_viz_call = false;
    let mut saw_viz_output = false;
    let mut saw_crawl_perm = false;
    let mut answer = String::new();
    loop {
        match next_event(&mut events).await {
            SessionEvent::ToolCall {
                id,
                name,
                raw_input,
            } if id == "exec-viz" => {
                assert_eq!(name.as_deref(), Some("mcp__owc__visualize"));
                assert_eq!(
                    raw_input
                        .as_ref()
                        .and_then(|v| v.get("kind"))
                        .and_then(serde_json::Value::as_str),
                    Some("table")
                );
                saw_viz_call = true;
            }
            SessionEvent::ToolCallUpdate {
                id,
                name,
                status,
                output_text,
                ..
            } if id == "exec-viz" && status == Some(ToolCallStatus::Completed) => {
                assert_eq!(name.as_deref(), Some("mcp__owc__visualize"));
                assert_eq!(
                    output_text.as_deref(),
                    Some("{\"title\":\"Pages\",\"kind\":\"table\"}")
                );
                saw_viz_output = true;
            }
            SessionEvent::PermissionRequest {
                request_id,
                tool_name,
                raw_input,
            } => {
                assert_eq!(tool_name, "mcp__owc__crawl");
                assert_eq!(
                    raw_input
                        .as_ref()
                        .and_then(|v| v.get("pattern"))
                        .and_then(serde_json::Value::as_str),
                    Some("example.test/*")
                );
                assert_eq!(
                    raw_input
                        .as_ref()
                        .and_then(|v| v.get("limit"))
                        .and_then(serde_json::Value::as_u64),
                    Some(2)
                );
                saw_crawl_perm = true;
                session.respond_permission(&request_id, true).unwrap();
            }
            SessionEvent::TextDelta { text } => answer.push_str(&text),
            SessionEvent::TurnDone { stop_reason } => {
                assert_eq!(stop_reason, StopReason::EndTurn);
                break;
            }
            SessionEvent::TurnError { message } => panic!("unexpected error: {message}"),
            _ => {}
        }
    }
    assert!(saw_viz_call);
    assert!(saw_viz_output);
    assert!(saw_crawl_perm);
    let report: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(report["mode"], "read-only");
    assert_eq!(report["crawl"], "allow_once");

    session.close().await;
    assert!(matches!(
        next_event(&mut events).await,
        SessionEvent::Closed
    ));
}

#[tokio::test]
async fn multi_turn_session_handles_interactive_crawl_permissions_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("mock_multi_acp.py");
    write_multi_turn_mock_agent(&script_path);
    let agent_cmd = format!("python3 {}", script_path.display());

    let (session, mut events) = AgentSession::start(SessionConfig {
        data_dir: dir.path().to_path_buf(),
        agent_override: Some(agent_cmd),
        owc_exe: Path::new("/bin/true").to_path_buf(),
        mcp_args: vec!["mcp".into()],
        instructions: "SYSTEM_INSTRUCTIONS".into(),
        crawl_policy: ToolPolicy::AskUser,
        view_policy: ToolPolicy::AskUser,
    })
    .await
    .unwrap();

    match next_event(&mut events).await {
        SessionEvent::Ready { display_name } => assert_eq!(display_name, "python3"),
        other => panic!("expected Ready, got {other:?}"),
    }

    session.send_prompt("turn one question".into()).unwrap();

    let mut turn1_text = String::new();
    let mut saw_tool_output = false;
    let mut saw_perm_request = false;
    loop {
        match next_event(&mut events).await {
            SessionEvent::PermissionRequest {
                request_id,
                tool_name,
                raw_input,
            } => {
                saw_perm_request = true;
                assert_eq!(tool_name, "mcp__owc__crawl");
                assert_eq!(
                    raw_input
                        .as_ref()
                        .and_then(|v| v.get("pattern"))
                        .and_then(serde_json::Value::as_str),
                    Some("example.test/*")
                );
                session.respond_permission(&request_id, true).unwrap();
            }
            SessionEvent::ToolCallUpdate {
                status,
                output_text,
                ..
            } => {
                if status == Some(ToolCallStatus::Completed) {
                    assert_eq!(output_text.as_deref(), Some("{\"chart\":\"bar\"}"));
                    saw_tool_output = true;
                }
            }
            SessionEvent::TextDelta { text } => turn1_text.push_str(&text),
            SessionEvent::TurnDone { stop_reason } => {
                assert_eq!(stop_reason, StopReason::EndTurn);
                break;
            }
            SessionEvent::TurnError { message } => panic!("unexpected turn error: {message}"),
            _ => {}
        }
    }
    assert!(saw_perm_request);
    assert!(saw_tool_output);
    let report1: serde_json::Value = serde_json::from_str(&turn1_text).unwrap();
    assert_eq!(report1["turn"], 1);
    assert_eq!(report1["session_id"], "sess-multi-1");
    assert!(
        report1["prompt"]
            .as_str()
            .unwrap()
            .contains("SYSTEM_INSTRUCTIONS")
    );
    assert_eq!(report1["decisions"]["sql"], "allow-once");
    assert_eq!(report1["decisions"]["visualize"], "allow-once");
    assert_eq!(report1["decisions"]["bash"], "reject");
    assert_eq!(report1["decisions"]["crawl"], "allow-once");

    session.send_prompt("turn two follow-up".into()).unwrap();

    let mut turn2_text = String::new();
    loop {
        match next_event(&mut events).await {
            SessionEvent::PermissionRequest { request_id, .. } => {
                session.respond_permission(&request_id, false).unwrap();
            }
            SessionEvent::TextDelta { text } => turn2_text.push_str(&text),
            SessionEvent::TurnDone { stop_reason } => {
                assert_eq!(stop_reason, StopReason::EndTurn);
                break;
            }
            SessionEvent::TurnError { message } => panic!("unexpected turn error: {message}"),
            _ => {}
        }
    }
    let report2: serde_json::Value = serde_json::from_str(&turn2_text).unwrap();
    assert_eq!(report2["turn"], 2);
    assert_eq!(report2["session_id"], "sess-multi-1");
    assert_eq!(report2["prompt"], "turn two follow-up");
    assert_eq!(report2["decisions"]["crawl"], "reject");

    session.send_prompt("WAIT_FOR_CANCEL".into()).unwrap();
    let mut cancel_text = String::new();
    loop {
        match next_event(&mut events).await {
            SessionEvent::PermissionRequest { .. } => {
                session.cancel_turn().unwrap();
            }
            SessionEvent::TextDelta { text } => cancel_text.push_str(&text),
            SessionEvent::TurnDone { stop_reason } => {
                assert_eq!(stop_reason, StopReason::Cancelled);
                break;
            }
            SessionEvent::TurnError { message } => panic!("unexpected turn error: {message}"),
            _ => {}
        }
    }
    let cancel_report: serde_json::Value = serde_json::from_str(&cancel_text).unwrap();
    assert_eq!(cancel_report["turn"], 3);
    assert_eq!(cancel_report["cancelled"], true);

    session.close().await;
    assert!(matches!(
        next_event(&mut events).await,
        SessionEvent::Closed
    ));
}

#[test]
fn shared_instructions_include_schema_reference_and_tables() {
    let tables = schema_tables();
    assert!(tables.starts_with("## Reading the tables"));
    assert!(mcp_instructions().contains(SCHEMA_RESOURCE_URI));
    assert!(ai_instructions().contains(tables));
}

#[tokio::test]
async fn claude_harness_id_launches_cached_claude_binary() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("mock_claude_acp.py");
    write_multi_turn_mock_agent(&script_path);

    let cache_dir = dir
        .path()
        .join("agents")
        .join("claude-agent-acp")
        .join(CLAUDE_ACP_VERSION);
    fs::create_dir_all(&cache_dir).unwrap();
    let binary = cache_dir.join("claude-agent-acp");
    fs::write(
        &binary,
        format!("#!/bin/sh\nexec python3 {}\n", script_path.display()),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

    let harnesses = detect_harnesses(dir.path(), None);
    let claude = harnesses
        .iter()
        .find(|h| h.id == CLAUDE_HARNESS_ID)
        .expect("expected claude harness");
    assert!(claude.available);
    assert!(!claude.needs_download);
    assert_eq!(OVERRIDE_HARNESS_ID, "override");

    let (session, mut events) = AgentSession::start(SessionConfig {
        data_dir: dir.path().to_path_buf(),
        agent_override: Some(claude.id.clone()),
        owc_exe: Path::new("/bin/true").to_path_buf(),
        mcp_args: vec!["mcp".into()],
        instructions: ai_instructions(),
        crawl_policy: ToolPolicy::AskUser,
        view_policy: ToolPolicy::AskUser,
    })
    .await
    .unwrap();

    match next_event(&mut events).await {
        SessionEvent::Ready { display_name } => assert_eq!(display_name, "Claude Code"),
        other => panic!("expected Ready for Claude Code, got {other:?}"),
    }

    session.close().await;
    assert!(matches!(
        next_event(&mut events).await,
        SessionEvent::Closed
    ));
}
