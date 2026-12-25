use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use agent_client_protocol::v1::schema::{StopReason, ToolCallStatus};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::harness::{CLAUDE_HARNESS_ID, format_harness_error};
use crate::models::{ModelChoice, ModelInfo};
use crate::policy::{McpServerSpec, SessionPolicy, ToolPolicy};
use crate::session::{
    CancelHandle, DriverContext, PermissionReply, SessionCommand, SessionEvent, cancel_all_pending,
    extract_json_text,
};
use crate::stdio::{collect_exit_error, spawn_stderr_tail, spawn_stdin_writer};

pub(crate) const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct ClaudeDriverConfig {
    pub cli: PathBuf,
    pub path_env: OsString,
    pub workspace_dir: PathBuf,
    pub instructions: String,
    pub policy: SessionPolicy,
    pub startup_timeout: Duration,
}

fn write_session_files(
    mcp_servers: &[McpServerSpec],
    instructions: &str,
) -> Result<(tempfile::TempDir, PathBuf, PathBuf), String> {
    let dir = tempfile::Builder::new()
        .prefix("owc-claude-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|error| format!("creating temporary Claude config directory: {error}"))?;

    let mcp_path = dir.path().join("mcp.json");
    let mut servers = serde_json::Map::new();
    for spec in mcp_servers {
        servers.insert(
            spec.name.clone(),
            json!({
                "command": spec.command.display().to_string(),
                "args": spec.args,
            }),
        );
    }
    let config = json!({ "mcpServers": servers });
    let bytes =
        serde_json::to_vec(&config).map_err(|error| format!("serialising MCP config: {error}"))?;
    fs::write(&mcp_path, bytes).map_err(|error| format!("writing MCP config: {error}"))?;
    fs::set_permissions(&mcp_path, Permissions::from_mode(0o600))
        .map_err(|error| format!("securing MCP config: {error}"))?;

    let prompt_path = dir.path().join("instructions.txt");
    fs::write(&prompt_path, instructions.as_bytes())
        .map_err(|error| format!("writing instructions file: {error}"))?;
    fs::set_permissions(&prompt_path, Permissions::from_mode(0o600))
        .map_err(|error| format!("securing instructions file: {error}"))?;

    Ok((dir, mcp_path, prompt_path))
}

fn send_control_response(
    stdin_tx: &mpsc::UnboundedSender<String>,
    request_id: &str,
    response: Value,
) {
    let msg = json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": response,
        }
    });
    if let Ok(line) = serde_json::to_string(&msg) {
        let _ = stdin_tx.send(line);
    }
}

fn send_control_error(stdin_tx: &mpsc::UnboundedSender<String>, request_id: &str, error: &str) {
    let msg = json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": error,
        }
    });
    if let Ok(line) = serde_json::to_string(&msg) {
        let _ = stdin_tx.send(line);
    }
}

fn read_models(init: &Value) -> Vec<ModelInfo> {
    let listed = init
        .pointer("/response/models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let default = listed.iter().find(|model| model["value"] == "default");
    listed
        .iter()
        .filter_map(|model| {
            let id = model["value"].as_str().filter(|id| *id != "default")?;
            let name = model["description"]
                .as_str()
                .and_then(|text| text.split_once(" · "))
                .map(|(name, _)| name)
                .or_else(|| model["displayName"].as_str())
                .unwrap_or(id);
            Some(ModelInfo {
                id: id.to_owned(),
                name: name.to_owned(),
                is_default: default.is_some_and(|default| {
                    !model["resolvedModel"].is_null()
                        && default["resolvedModel"] == model["resolvedModel"]
                }),
                levels: read_strings(&model["supportedEffortLevels"]),
            })
        })
        .collect()
}

fn read_strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn send_choice(
    stdin_tx: &mpsc::UnboundedSender<String>,
    next_ctrl_id: &AtomicU64,
    choice: &ModelChoice,
) {
    let model = choice.model.as_deref().unwrap_or("default");
    for request in [
        json!({ "subtype": "set_model", "model": model }),
        json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": choice.level } }),
    ] {
        let id = next_ctrl_id.fetch_add(1, Ordering::Relaxed);
        let _ = stdin_tx.send(
            json!({
                "type": "control_request",
                "request_id": format!("owc-choice-{id}"),
                "request": request,
            })
            .to_string(),
        );
    }
}

fn extract_result_error(msg: &Value, last_assistant_error: Option<&str>) -> String {
    if let Some(text) = msg.get("result").and_then(Value::as_str)
        && !text.trim().is_empty()
    {
        return text.trim().to_owned();
    }
    if let Some(errors) = msg.get("errors").and_then(Value::as_array) {
        let joined: Vec<&str> = errors
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !joined.is_empty() {
            return joined.join("; ");
        }
    }
    if let Some(err) = last_assistant_error
        && !err.trim().is_empty()
    {
        return err.trim().to_owned();
    }
    "Claude Code turn failed".to_owned()
}

pub(crate) async fn run_claude_driver(cfg: ClaudeDriverConfig, ctx: DriverContext) {
    let DriverContext {
        workspace_guard: _workspace_guard,
        mut cmd_rx,
        mut shutdown_rx,
        events_tx,
        active,
        pending_permissions,
        next_perm_id,
        pending_cancel,
    } = ctx;
    let (_session_dir, mcp_config_path, prompt_path) =
        match write_session_files(&cfg.policy.mcp_servers, &cfg.instructions) {
            Ok(files) => files,
            Err(message) => {
                let _ = events_tx.send(SessionEvent::TurnError { message });
                let _ = events_tx.send(SessionEvent::Closed);
                return;
            }
        };

    let tools_arg = cfg.policy.harness_capabilities.claude_tools_arg();
    let mut command = Command::new(&cfg.cli);
    command
        .args([
            "--print",
            "--input-format=stream-json",
            "--output-format=stream-json",
            "--verbose",
            "--include-partial-messages",
            "--tools",
        ])
        .arg(&tools_arg)
        .args([
            "--permission-mode",
            "default",
            "--setting-sources",
            "",
            "--mcp-config",
        ])
        .arg(&mcp_config_path)
        .args([
            "--strict-mcp-config",
            "--permission-prompt-tool",
            "stdio",
            "--no-session-persistence",
            "--append-system-prompt-file",
        ])
        .arg(&prompt_path)
        .current_dir(&cfg.workspace_dir)
        .env("PATH", &cfg.path_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = events_tx.send(SessionEvent::TurnError {
                message: format!("starting Claude Code: {error}"),
            });
            let _ = events_tx.send(SessionEvent::Closed);
            return;
        }
    };

    let Some(child_stdin) = child.stdin.take() else {
        let _ = events_tx.send(SessionEvent::TurnError {
            message: "Claude Code stdin unavailable".into(),
        });
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    };
    let Some(child_stdout) = child.stdout.take() else {
        let _ = events_tx.send(SessionEvent::TurnError {
            message: "Claude Code stdout unavailable".into(),
        });
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    };

    let (stderr_tail, mut stderr_task) = spawn_stderr_tail(child.stderr.take());
    let (stdin_tx, writer_task) = spawn_stdin_writer(child_stdin);

    let mut lines = BufReader::new(child_stdout).lines();
    let init_id = "owc-init-1";
    let init_req = json!({
        "type": "control_request",
        "request_id": init_id,
        "request": { "subtype": "initialize" }
    });
    if let Ok(line) = serde_json::to_string(&init_req) {
        let _ = stdin_tx.send(line);
    }

    let startup_deadline = tokio::time::Instant::now() + cfg.startup_timeout;
    let mut initialized = false;
    let mut models = Vec::new();
    loop {
        let remaining = startup_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let _ = events_tx.send(SessionEvent::TurnError {
                message: "Claude Code timed out during startup".into(),
            });
            break;
        }
        let line = tokio::select! {
            biased;
            _ = &mut shutdown_rx => {
                let _ = child.kill().await;
                break;
            }
            res = tokio::time::timeout(remaining, lines.next_line()) => {
                match res {
                    Ok(line) => line,
                    Err(_) => {
                        let _ = events_tx.send(SessionEvent::TurnError {
                            message: "Claude Code timed out during startup".into(),
                        });
                        break;
                    }
                }
            }
        };
        match line {
            Ok(Some(raw)) => {
                let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if msg.get("type").and_then(Value::as_str) == Some("control_response")
                    && let Some(resp) = msg.get("response")
                    && resp.get("request_id").and_then(Value::as_str) == Some(init_id)
                {
                    if resp.get("subtype").and_then(Value::as_str) == Some("error") {
                        let err = resp
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Claude Code failed to initialise");
                        let _ = events_tx.send(SessionEvent::TurnError {
                            message: format_harness_error(err, CLAUDE_HARNESS_ID),
                        });
                        break;
                    }
                    models = read_models(resp);
                    initialized = true;
                    break;
                }
            }
            Ok(None) | Err(_) => {
                let raw_err = collect_exit_error(
                    &mut child,
                    &mut stderr_task,
                    &stderr_tail,
                    &mut shutdown_rx,
                    "Claude Code closed unexpectedly during startup",
                )
                .await;
                let _ = events_tx.send(SessionEvent::TurnError {
                    message: format_harness_error(&raw_err, CLAUDE_HARNESS_ID),
                });
                break;
            }
        }
    }

    if !initialized {
        writer_task.abort();
        if let Some(task) = stderr_task.take() {
            task.abort();
        }
        let _ = child.kill().await;
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    let turn_active = Arc::new(AtomicBool::new(false));
    let next_ctrl_id = Arc::new(AtomicU64::new(2));
    if let Ok(mut guard) = active.lock() {
        *guard = Some(CancelHandle::Claude {
            stdin_tx: stdin_tx.clone(),
            cancelled: Arc::clone(&cancelled),
            turn_active: Arc::clone(&turn_active),
            pending_cancel: Arc::clone(&pending_cancel),
            next_req_id: Arc::clone(&next_ctrl_id),
        });
    }
    let _ = events_tx.send(SessionEvent::Ready {
        display_name: "Claude Code".to_owned(),
    });

    let mut known_tools: HashMap<String, String> = HashMap::new();
    let mut emitted_tools: HashSet<String> = HashSet::new();
    let mut streamed_text = String::new();
    let mut last_assistant_error: Option<String> = None;
    let mut applied = ModelChoice::default();

    loop {
        let is_turn_active = turn_active.load(Ordering::SeqCst);
        tokio::select! {
            biased;
            _ = &mut shutdown_rx => break,
            cmd = cmd_rx.recv(), if !is_turn_active => {
                let Some(cmd) = cmd else {
                    break;
                };
                match cmd {
                    SessionCommand::Models(reply) => {
                        let _ = reply.send(models.clone());
                    }
                    SessionCommand::Prompt { text: prompt_text, mut choice } => {
                        if pending_cancel.swap(false, Ordering::SeqCst) {
                            let _ = events_tx.send(SessionEvent::TurnDone {
                                stop_reason: StopReason::Cancelled,
                            });
                            continue;
                        }
                        if !choice.is_offered(&models) {
                            choice = ModelChoice::default();
                            let _ = events_tx.send(SessionEvent::ChoiceUnavailable);
                        }
                        if choice != applied {
                            send_choice(&stdin_tx, &next_ctrl_id, &choice);
                            applied = choice;
                        }
                        cancelled.store(false, Ordering::SeqCst);
                        streamed_text.clear();
                        last_assistant_error = None;
                        turn_active.store(true, Ordering::SeqCst);
                        let msg = json!({
                            "type": "user",
                            "message": {
                                "role": "user",
                                "content": prompt_text,
                            }
                        });
                        if let Ok(line) = serde_json::to_string(&msg)
                            && stdin_tx.send(line).is_err()
                        {
                            let _ = events_tx.send(SessionEvent::TurnError {
                                message: "Claude Code session closed unexpectedly".into(),
                            });
                            break;
                        }
                    }
                }
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(raw)) => {
                        let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                            continue;
                        };
                        match msg.get("type").and_then(Value::as_str) {
                            Some("stream_event") => {
                                let Some(event) = msg.get("event") else {
                                    continue;
                                };
                                match event.get("type").and_then(Value::as_str) {
                                    Some("message_start") => {
                                        streamed_text.clear();
                                    }
                                    Some("content_block_delta") => {
                                        if let Some(delta) = event.get("delta")
                                            && delta.get("type").and_then(Value::as_str) == Some("text_delta")
                                            && let Some(text) = delta.get("text").and_then(Value::as_str)
                                            && !text.is_empty()
                                        {
                                            streamed_text.push_str(text);
                                            let _ = events_tx.send(SessionEvent::TextDelta {
                                                text: text.to_owned(),
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Some("assistant") => {
                                if let Some(err) = msg.get("error").and_then(Value::as_str) {
                                    last_assistant_error = Some(err.to_owned());
                                }
                                let mut full_text = String::new();
                                if let Some(blocks) = msg
                                    .get("message")
                                    .and_then(|m| m.get("content"))
                                    .and_then(Value::as_array)
                                {
                                    for block in blocks {
                                        match block.get("type").and_then(Value::as_str) {
                                            Some("tool_use") => {
                                                let Some(id) = block.get("id").and_then(Value::as_str) else {
                                                    continue;
                                                };
                                                let name = block
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .map(|n| cfg.policy.normalize_tool_name(n));
                                                let raw_input = block.get("input").cloned();
                                                if let Some(n) = &name {
                                                    known_tools.insert(id.to_owned(), n.clone());
                                                }
                                                if emitted_tools.insert(id.to_owned()) {
                                                    let _ = events_tx.send(SessionEvent::ToolCall {
                                                        id: id.to_owned(),
                                                        name,
                                                        raw_input,
                                                    });
                                                }
                                            }
                                            Some("text") => {
                                                if let Some(text) = block.get("text").and_then(Value::as_str) {
                                                    full_text.push_str(text);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                if !full_text.is_empty() {
                                    if streamed_text.is_empty() {
                                        let _ = events_tx.send(SessionEvent::TextDelta {
                                            text: full_text,
                                        });
                                    } else if let Some(suffix) = full_text.strip_prefix(&streamed_text)
                                        && !suffix.is_empty()
                                    {
                                        let _ = events_tx.send(SessionEvent::TextDelta {
                                            text: suffix.to_owned(),
                                        });
                                    }
                                }
                                streamed_text.clear();
                            }
                            Some("user") => {
                                if let Some(blocks) = msg
                                    .get("message")
                                    .and_then(|m| m.get("content"))
                                    .and_then(Value::as_array)
                                {
                                    for block in blocks {
                                        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                                            continue;
                                        }
                                        let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                                            continue;
                                        };
                                        let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
                                        let raw_output = block.get("content").cloned();
                                        let output_text = raw_output.as_ref().and_then(extract_json_text);
                                        let name = known_tools.get(id).cloned();
                                        let _ = events_tx.send(SessionEvent::ToolCallUpdate {
                                            id: id.to_owned(),
                                            name,
                                            status: Some(if is_error {
                                                ToolCallStatus::Failed
                                            } else {
                                                ToolCallStatus::Completed
                                            }),
                                            raw_input: None,
                                            raw_output,
                                            output_text,
                                        });
                                    }
                                }
                            }
                            Some("control_request") => {
                                let Some(req_id) = msg.get("request_id").and_then(Value::as_str) else {
                                    continue;
                                };
                                let req = msg.get("request");
                                let subtype = req.and_then(|r| r.get("subtype")).and_then(Value::as_str);
                                if subtype == Some("can_use_tool") {
                                    let raw_name = req
                                        .and_then(|r| r.get("tool_name"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    let tool_name = cfg.policy.normalize_tool_name(raw_name);
                                    let input = req
                                        .and_then(|r| r.get("input"))
                                        .cloned()
                                        .unwrap_or_else(|| json!({}));
                                    match cfg.policy.evaluate_tool(&tool_name) {
                                        ToolPolicy::AllowAll => {
                                            send_control_response(
                                                &stdin_tx,
                                                req_id,
                                                json!({
                                                    "behavior": "allow",
                                                    "updatedInput": input,
                                                }),
                                            );
                                        }
                                        ToolPolicy::DenyAll => {
                                            send_control_response(
                                                &stdin_tx,
                                                req_id,
                                                json!({
                                                    "behavior": "deny",
                                                    "message": "Tool is not allowed in this OWC session.",
                                                }),
                                            );
                                        }
                                        ToolPolicy::AskUser => {
                                            let perm_id = format!(
                                                "perm-{}",
                                                next_perm_id.fetch_add(1, Ordering::Relaxed)
                                            );
                                            let (tx, rx) = oneshot::channel::<PermissionReply>();
                                            if let Ok(mut pending) = pending_permissions.lock() {
                                                pending.insert(perm_id.clone(), tx);
                                            }
                                            let _ = events_tx.send(SessionEvent::PermissionRequest {
                                                request_id: perm_id.clone(),
                                                tool_name,
                                                raw_input: Some(input.clone()),
                                            });
                                            let pending_cleanup = Arc::clone(&pending_permissions);
                                            let stdin_reply = stdin_tx.clone();
                                            let req_id_owned = req_id.to_owned();
                                            tokio::spawn(async move {
                                                let payload = match rx.await {
                                                    Ok(PermissionReply::Allow) => json!({
                                                        "behavior": "allow",
                                                        "updatedInput": input,
                                                    }),
                                                    Ok(PermissionReply::Deny) => json!({
                                                        "behavior": "deny",
                                                        "message": "The user denied this tool call.",
                                                    }),
                                                    Ok(PermissionReply::Cancel) | Err(_) => json!({
                                                        "behavior": "deny",
                                                        "message": "The user cancelled this prompt.",
                                                    }),
                                                };
                                                if let Ok(mut pending) = pending_cleanup.lock() {
                                                    pending.remove(&perm_id);
                                                }
                                                send_control_response(&stdin_reply, &req_id_owned, payload);
                                            });
                                        }
                                    }
                                } else {
                                    send_control_error(
                                        &stdin_tx,
                                        req_id,
                                        "Unsupported control request in OWC session",
                                    );
                                }
                            }
                            Some("result") => {
                                turn_active.store(false, Ordering::SeqCst);
                                cancel_all_pending(&pending_permissions);
                                let was_cancelled = cancelled.swap(false, Ordering::SeqCst);
                                let subtype = msg.get("subtype").and_then(Value::as_str).unwrap_or("");
                                let is_error = msg.get("is_error").and_then(Value::as_bool) == Some(true);
                                if was_cancelled || subtype == "interrupted" {
                                    let _ = events_tx.send(SessionEvent::TurnDone {
                                        stop_reason: StopReason::Cancelled,
                                    });
                                } else if is_error {
                                    let err = extract_result_error(&msg, last_assistant_error.as_deref());
                                    let _ = events_tx.send(SessionEvent::TurnError {
                                        message: format_harness_error(&err, CLAUDE_HARNESS_ID),
                                    });
                                } else {
                                    let _ = events_tx.send(SessionEvent::TurnDone {
                                        stop_reason: StopReason::EndTurn,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    Ok(None) | Err(_) => {
                        if turn_active.load(Ordering::SeqCst) {
                            let raw_err = collect_exit_error(
                                &mut child,
                                &mut stderr_task,
                                &stderr_tail,
                                &mut shutdown_rx,
                                "Claude Code closed unexpectedly",
                            )
                            .await;
                            let _ = events_tx.send(SessionEvent::TurnError {
                                message: format_harness_error(&raw_err, CLAUDE_HARNESS_ID),
                            });
                        }
                        break;
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = active.lock() {
        *guard = None;
    }
    cancel_all_pending(&pending_permissions);
    drop(stdin_tx);
    writer_task.abort();
    if let Some(task) = stderr_task.take() {
        task.abort();
    }
    let _ = child.kill().await;
    let _ = events_tx.send(SessionEvent::Closed);
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::harness::LaunchPlan;
    use crate::session::{AgentSession, SessionConfig};

    async fn next_event(rx: &mut mpsc::UnboundedReceiver<SessionEvent>) -> SessionEvent {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timed out waiting for Claude session event")
            .expect("Claude event channel closed unexpectedly")
    }

    #[tokio::test]
    async fn claude_driver_isolates_settings_streams_suffix_gates_permissions_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock_claude.py");
        let body = r####"#!/usr/bin/env python3
import json, queue, sys, threading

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

args = sys.argv[1:]
mcp_cfg = None
prompt_file_text = ""
for i, a in enumerate(args):
    if a == "--mcp-config" and i + 1 < len(args):
        with open(args[i + 1], "r", encoding="utf-8") as f:
            mcp_cfg = json.load(f)
    if a == "--append-system-prompt-file" and i + 1 < len(args):
        with open(args[i + 1], "r", encoding="utf-8") as f:
            prompt_file_text = f.read()

req_seq = 10

def ask_tool(tool_name, tool_input):
    global req_seq
    req_seq += 1
    rid = f"cli-req-{req_seq}"
    send({
        "type": "control_request",
        "request_id": rid,
        "request": {
            "subtype": "can_use_tool",
            "tool_name": tool_name,
            "input": tool_input,
        },
    })
    while True:
        msg = in_q.get()
        if msg is None:
            sys.exit(0)
        if msg.get("type") == "control_response" and msg.get("response", {}).get("request_id") == rid:
            return msg["response"]["response"]["behavior"]
        if msg.get("type") == "control_request" and msg.get("request", {}).get("subtype") == "interrupt":
            send({
                "type": "control_response",
                "response": {"subtype": "success", "request_id": msg["request_id"], "response": {}},
            })
            return "interrupted"

turn = 0
while True:
    msg = in_q.get()
    if msg is None:
        break
    mtype = msg.get("type")
    if mtype == "control_request":
        subtype = msg.get("request", {}).get("subtype")
        if subtype == "initialize":
            send({
                "type": "control_response",
                "response": {"subtype": "success", "request_id": msg["request_id"], "response": {}},
            })
    elif mtype == "user":
        turn += 1
        prompt = msg["message"]["content"]
        if prompt == "AUTH_FAIL":
            send({"type": "result", "subtype": "error_during_execution", "is_error": True, "result": "authentication_failed"})
            continue
        if prompt == "CANCEL_ME":
            decision = ask_tool("mcp__owc__crawl", {"crawls": [{"pattern": "slow.test/*", "limit": 1}]})
            got_interrupt = decision == "interrupted"
            if not got_interrupt:
                while True:
                    nxt = in_q.get()
                    if nxt is None:
                        sys.exit(0)
                    if nxt.get("type") == "control_request" and nxt.get("request", {}).get("subtype") == "interrupt":
                        got_interrupt = True
                        break
            send({"type": "result", "subtype": "interrupted", "is_error": False})
            continue

        decisions = {
            "sql": ask_tool("mcp__owc__sql", {"query": "SELECT 1"}),
            "bash": ask_tool("Bash", {"command": "ls"}),
            "crawl": ask_tool("mcp__owc__crawl", {"crawls": [{"pattern": "example.test/*", "limit": 3}, {"pattern": "other.test/", "limit": 1}]}),
        }
        send({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": f"tu-{turn}",
                    "name": "mcp__owc__sql",
                    "input": {"query": "SELECT 1"},
                }]
            },
        })
        send({
            "type": "user",
            "message": {
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": f"tu-{turn}",
                    "is_error": False,
                    "content": [{"type": "text", "text": "{\"total_rows\":1}"}],
                }]
            },
        })
        payload = json.dumps({
            "turn": turn,
            "prompt": prompt,
            "strict_mcp": "--strict-mcp-config" in args,
            "tools_empty": "--tools" in args and args[args.index("--tools") + 1] == "",
            "perm_default": "--permission-mode" in args and args[args.index("--permission-mode") + 1] == "default",
            "setting_sources_empty": "--setting-sources" in args and args[args.index("--setting-sources") + 1] == "",
            "prompt_in_argv": "OWC_INSTRUCTIONS" in " ".join(args),
            "prompt_in_file": prompt_file_text == "OWC_INSTRUCTIONS",
            "mcp_owc": mcp_cfg["mcpServers"]["owc"]["args"] if mcp_cfg else [],
            "decisions": decisions,
        })
        half = len(payload) // 2
        send({"type": "stream_event", "event": {"type": "message_start"}})
        send({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": payload[:half]},
            },
        })
        send({
            "type": "assistant",
            "message": {"content": [{"type": "text", "text": payload}]},
        })
        send({"type": "result", "subtype": "success", "is_error": False})
"####;
        fs::write(&script, body).unwrap();
        fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();

        let (session, mut events) = AgentSession::start_with_plan(
            SessionConfig {
                data_dir: dir.path().to_path_buf(),
                agent_override: None,
                instructions: "OWC_INSTRUCTIONS".into(),
                policy: SessionPolicy::owc(
                    PathBuf::from("/bin/true"),
                    vec!["mcp".into(), "--read-only".into()],
                    ToolPolicy::AskUser,
                    ToolPolicy::AskUser,
                ),
            },
            LaunchPlan::Claude {
                cli: script,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
            },
        )
        .await
        .unwrap();

        match next_event(&mut events).await {
            SessionEvent::Ready { display_name } => assert_eq!(display_name, "Claude Code"),
            other => panic!("expected Ready, got {other:?}"),
        }

        session.send_prompt("turn one".into()).unwrap();
        let mut turn1 = String::new();
        let mut saw_tool_call = false;
        let mut saw_tool_result = false;
        loop {
            match next_event(&mut events).await {
                SessionEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    ..
                } => {
                    assert_eq!(tool_name, "mcp__owc__crawl");
                    session.respond_permission(&request_id, true).unwrap();
                }
                SessionEvent::ToolCall { id, name, .. } if id == "tu-1" => {
                    assert_eq!(name.as_deref(), Some("mcp__owc__sql"));
                    saw_tool_call = true;
                }
                SessionEvent::ToolCallUpdate {
                    id,
                    status,
                    output_text,
                    ..
                } if id == "tu-1" => {
                    assert_eq!(status, Some(ToolCallStatus::Completed));
                    assert_eq!(output_text.as_deref(), Some("{\"total_rows\":1}"));
                    saw_tool_result = true;
                }
                SessionEvent::TextDelta { text } => turn1.push_str(&text),
                SessionEvent::TurnDone { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    break;
                }
                SessionEvent::TurnError { message } => panic!("unexpected error: {message}"),
                _ => {}
            }
        }
        assert!(saw_tool_call && saw_tool_result);
        let report1: Value = serde_json::from_str(&turn1).unwrap();
        assert_eq!(report1["turn"], 1);
        assert_eq!(report1["strict_mcp"], true);
        assert_eq!(report1["tools_empty"], true);
        assert_eq!(report1["perm_default"], true);
        assert_eq!(report1["setting_sources_empty"], true);
        assert_eq!(report1["prompt_in_argv"], false);
        assert_eq!(report1["prompt_in_file"], true);
        assert_eq!(report1["mcp_owc"], json!(["mcp", "--read-only"]));
        assert_eq!(report1["decisions"]["sql"], "allow");
        assert_eq!(report1["decisions"]["bash"], "deny");
        assert_eq!(report1["decisions"]["crawl"], "allow");

        session.send_prompt("AUTH_FAIL".into()).unwrap();
        match next_event(&mut events).await {
            SessionEvent::TurnError { message } => assert!(message.contains("claude auth login")),
            other => panic!("expected auth TurnError, got {other:?}"),
        }

        session.send_prompt("CANCEL_ME".into()).unwrap();
        loop {
            match next_event(&mut events).await {
                SessionEvent::PermissionRequest { .. } => {
                    session.cancel_turn().unwrap();
                }
                SessionEvent::TurnDone { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::Cancelled);
                    break;
                }
                SessionEvent::TurnError { message } => panic!("unexpected error: {message}"),
                _ => {}
            }
        }

        session.close().await;
        assert!(matches!(
            next_event(&mut events).await,
            SessionEvent::Closed
        ));
    }

    #[tokio::test]
    async fn claude_driver_times_out_silent_startup_and_closes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let silent = dir.path().join("silent_claude.sh");
        fs::write(&silent, b"#!/bin/sh\nsleep 10\n").unwrap();
        fs::set_permissions(&silent, Permissions::from_mode(0o755)).unwrap();

        let workspace = tempfile::Builder::new()
            .prefix("ws-")
            .tempdir_in(dir.path())
            .unwrap();
        let workspace_path = workspace.path().to_path_buf();
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (_shutdown_tx, shutdown_rx) = oneshot::channel();
        let active = Arc::new(Mutex::new(None));
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let next_perm = Arc::new(AtomicU64::new(1));
        let pending_cancel = Arc::new(AtomicBool::new(false));

        let handle = tokio::spawn(run_claude_driver(
            ClaudeDriverConfig {
                cli: silent,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
                workspace_dir: workspace_path,
                instructions: "SYS".into(),
                policy: SessionPolicy::owc(
                    PathBuf::from("/bin/true"),
                    vec!["mcp".into()],
                    ToolPolicy::DenyAll,
                    ToolPolicy::DenyAll,
                ),
                startup_timeout: Duration::from_millis(200),
            },
            DriverContext {
                workspace_guard: workspace,
                cmd_rx,
                shutdown_rx,
                events_tx,
                active,
                pending_permissions: pending,
                next_perm_id: next_perm,
                pending_cancel,
            },
        ));

        match next_event(&mut events_rx).await {
            SessionEvent::TurnError { message } => assert!(message.contains("timed out")),
            other => panic!("expected startup timeout error, got {other:?}"),
        }
        assert!(matches!(
            next_event(&mut events_rx).await,
            SessionEvent::Closed
        ));
        handle.await.unwrap();
    }
}
