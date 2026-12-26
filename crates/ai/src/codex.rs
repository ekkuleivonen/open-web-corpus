use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::v1::schema::{StopReason, ToolCallStatus};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::harness::{CODEX_HARNESS_ID, format_harness_error};
use crate::models::{ModelChoice, ModelInfo};
use crate::policy::{SessionPolicy, ToolPolicy};
use crate::session::{
    CancelHandle, DriverContext, PermissionReply, SessionCommand, SessionEvent, cancel_all_pending,
    extract_output_text,
};
use crate::stdio::{collect_exit_error, spawn_stderr_tail, spawn_stdin_writer};

pub(crate) const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct CodexDriverConfig {
    pub cli: PathBuf,
    pub path_env: OsString,
    pub workspace_dir: PathBuf,
    pub instructions: String,
    pub policy: SessionPolicy,
    pub startup_timeout: Duration,
}

fn qualify_mcp_tool_name(policy: &SessionPolicy, server: &str, tool: &str) -> String {
    if policy
        .find_mcp_server(server)
        .is_some_and(|spec| spec.allows_tool_name(tool))
    {
        SessionPolicy::qualify_mcp_tool(server, tool)
    } else {
        format!("mcp__{server}__{tool}")
    }
}

fn send_json(stdin_tx: &mpsc::UnboundedSender<String>, value: &Value) -> bool {
    match serde_json::to_string(value) {
        Ok(line) => stdin_tx.send(line).is_ok(),
        Err(_) => false,
    }
}

fn send_rpc_result(stdin_tx: &mpsc::UnboundedSender<String>, id: &Value, result: Value) {
    let msg = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    });
    let _ = send_json(stdin_tx, &msg);
}

fn send_rpc_error(stdin_tx: &mpsc::UnboundedSender<String>, id: &Value, code: i64, message: &str) {
    let msg = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    });
    let _ = send_json(stdin_tx, &msg);
}

fn format_rpc_error_obj(err: &Value) -> String {
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Codex request failed");
    format_harness_error(message, CODEX_HARNESS_ID)
}

fn reject_server_request(stdin_tx: &mpsc::UnboundedSender<String>, method: &str, req_id: &Value) {
    match method {
        "mcpServer/elicitation/request" => {
            send_rpc_result(stdin_tx, req_id, json!({ "action": "decline" }));
        }
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            send_rpc_result(stdin_tx, req_id, json!({ "decision": "decline" }));
        }
        "execCommandApproval" | "applyPatchApproval" => {
            send_rpc_result(stdin_tx, req_id, json!({ "decision": "denied" }));
        }
        "item/permissions/requestApproval" => {
            send_rpc_result(
                stdin_tx,
                req_id,
                json!({ "permissions": {}, "scope": "turn" }),
            );
        }
        _ => {
            send_rpc_error(
                stdin_tx,
                req_id,
                -32601,
                "Unsupported request in OWC session",
            );
        }
    }
}

fn send_interrupt(
    stdin_tx: &mpsc::UnboundedSender<String>,
    next_rpc_id: &AtomicU64,
    thread_id: &str,
    turn_id: &str,
) {
    let rpc_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let _ = send_json(
        stdin_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "turn/interrupt",
            "params": {
                "threadId": thread_id,
                "turnId": turn_id,
            }
        }),
    );
}

fn collect_existing_mcp_servers(config_result: &Value) -> HashSet<String> {
    let mut names = HashSet::new();
    if let Some(servers) = config_result
        .get("config")
        .and_then(|c| c.get("mcp_servers"))
        .and_then(Value::as_object)
    {
        for key in servers.keys() {
            names.insert(key.clone());
        }
    }
    if let Some(layers) = config_result.get("layers").and_then(Value::as_array) {
        for layer in layers {
            if let Some(servers) = layer
                .get("config")
                .and_then(|c| c.get("mcp_servers"))
                .and_then(Value::as_object)
            {
                for key in servers.keys() {
                    names.insert(key.clone());
                }
            }
        }
    }
    names
}

fn build_mcp_servers_config(existing: &HashSet<String>, policy: &SessionPolicy) -> Value {
    let mut servers = Map::new();
    for name in existing {
        if policy.find_mcp_server(name).is_none() {
            servers.insert(name.clone(), json!({ "enabled": false }));
        }
    }
    for spec in &policy.mcp_servers {
        let mut tools = Map::new();
        for tool_name in spec.prompted_tools() {
            tools.insert(tool_name.to_owned(), json!({ "approval_mode": "prompt" }));
        }
        let default_mode = match spec.default_policy {
            ToolPolicy::AllowAll => "approve",
            ToolPolicy::AskUser | ToolPolicy::DenyAll => "prompt",
        };
        let mut entry = Map::new();
        entry.insert(
            "command".to_owned(),
            Value::String(spec.command.display().to_string()),
        );
        entry.insert("args".to_owned(), json!(spec.args));
        entry.insert("enabled".to_owned(), Value::Bool(true));
        entry.insert(
            "default_tools_approval_mode".to_owned(),
            Value::String(default_mode.to_owned()),
        );
        if spec.default_policy == ToolPolicy::DenyAll {
            entry.insert("enabled_tools".to_owned(), json!(spec.enabled_tools()));
        }
        entry.insert("tools".to_owned(), Value::Object(tools));
        servers.insert(spec.name.clone(), Value::Object(entry));
    }
    Value::Object(servers)
}

fn validate_codex_policy(policy: &SessionPolicy) -> Result<(), String> {
    if policy.harness_capabilities.web_search == ToolPolicy::AskUser {
        return Err(
            "Codex does not support AskUser approval for web search; use AllowAll or DenyAll."
                .to_owned(),
        );
    }
    if policy.harness_capabilities.file_read != ToolPolicy::DenyAll {
        return Err(
            "Codex does not support separate file_read capability gating in OWC sessions."
                .to_owned(),
        );
    }
    Ok(())
}

async fn read_rpc_response(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stdin_tx: &mpsc::UnboundedSender<String>,
    shutdown_rx: &mut oneshot::Receiver<()>,
    expected_id: u64,
    deadline: tokio::time::Instant,
) -> Result<Option<Result<Value, String>>, String> {
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("Codex timed out during startup".into());
        }
        let next = tokio::select! {
            biased;
            _ = &mut *shutdown_rx => return Ok(None),
            res = tokio::time::timeout(remaining, lines.next_line()) => {
                match res {
                    Ok(line) => line,
                    Err(_) => return Err("Codex timed out during startup".into()),
                }
            }
        };
        match next {
            Ok(Some(raw)) => {
                let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if let (Some(method), Some(req_id)) =
                    (msg.get("method").and_then(Value::as_str), msg.get("id"))
                {
                    reject_server_request(stdin_tx, method, req_id);
                    continue;
                }
                if msg.get("method").is_none()
                    && msg.get("id").and_then(Value::as_u64) == Some(expected_id)
                {
                    if let Some(err) = msg.get("error") {
                        return Ok(Some(Err(format_rpc_error_obj(err))));
                    }
                    return Ok(Some(Ok(msg.get("result").cloned().unwrap_or(Value::Null))));
                }
            }
            Ok(None) => return Err("Codex exited during startup".into()),
            Err(error) => return Err(format!("reading Codex output: {error}")),
        }
    }
}

fn read_models(list: &Value, start_model: Option<&str>) -> Vec<ModelInfo> {
    list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let id = model["model"].as_str().or_else(|| model["id"].as_str())?;
            let is_default = start_model == Some(id);
            if model["hidden"] == true && !is_default {
                return None;
            }
            Some(ModelInfo {
                id: id.to_owned(),
                name: model["displayName"].as_str().unwrap_or(id).to_owned(),
                is_default,
                levels: model["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|level| level["reasoningEffort"].as_str())
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect()
}

pub(crate) async fn run_codex_driver(cfg: CodexDriverConfig, ctx: DriverContext) {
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
    if let Err(message) = validate_codex_policy(&cfg.policy) {
        let _ = events_tx.send(SessionEvent::TurnError { message });
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    }
    let mut command = Command::new(&cfg.cli);
    command.args([
        "app-server",
        "--disable",
        "apps",
        "--disable",
        "connectors",
        "--disable",
        "plugins",
    ]);
    if cfg.policy.harness_capabilities.shell == ToolPolicy::DenyAll {
        command.args(["--disable", "shell_tool"]);
    }
    command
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
                message: format!("starting Codex: {error}"),
            });
            let _ = events_tx.send(SessionEvent::Closed);
            return;
        }
    };

    let Some(child_stdin) = child.stdin.take() else {
        let _ = events_tx.send(SessionEvent::TurnError {
            message: "Codex stdin unavailable".into(),
        });
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    };
    let Some(child_stdout) = child.stdout.take() else {
        let _ = events_tx.send(SessionEvent::TurnError {
            message: "Codex stdout unavailable".into(),
        });
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    };

    let (stderr_tail, mut stderr_task) = spawn_stderr_tail(child.stderr.take());
    let (stdin_tx, writer_task) = spawn_stdin_writer(child_stdin);

    let mut lines = BufReader::new(child_stdout).lines();
    let next_rpc_id = Arc::new(AtomicU64::new(1));
    let startup_deadline = tokio::time::Instant::now() + cfg.startup_timeout;

    let init_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let _ = send_json(
        &stdin_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "owc",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": true,
                }
            }
        }),
    );

    let init_ok = match read_rpc_response(
        &mut lines,
        &stdin_tx,
        &mut shutdown_rx,
        init_id,
        startup_deadline,
    )
    .await
    {
        Ok(Some(Ok(_))) => true,
        Ok(Some(Err(message))) => {
            let _ = events_tx.send(SessionEvent::TurnError { message });
            false
        }
        Ok(None) => false,
        Err(fallback) => {
            let raw = collect_exit_error(
                &mut child,
                &mut stderr_task,
                &stderr_tail,
                &mut shutdown_rx,
                &fallback,
            )
            .await;
            let _ = events_tx.send(SessionEvent::TurnError {
                message: format_harness_error(&raw, CODEX_HARNESS_ID),
            });
            false
        }
    };

    if !init_ok {
        writer_task.abort();
        if let Some(task) = stderr_task.take() {
            task.abort();
        }
        let _ = child.kill().await;
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    }

    let _ = send_json(
        &stdin_tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "initialized",
        }),
    );

    let config_read_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let _ = send_json(
        &stdin_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": config_read_id,
            "method": "config/read",
            "params": {}
        }),
    );
    let existing_servers = match read_rpc_response(
        &mut lines,
        &stdin_tx,
        &mut shutdown_rx,
        config_read_id,
        startup_deadline,
    )
    .await
    {
        Ok(Some(Ok(result))) => collect_existing_mcp_servers(&result),
        Ok(Some(Err(message))) => {
            let _ = events_tx.send(SessionEvent::TurnError {
                message: format!("Could not read Codex MCP configuration: {message}"),
            });
            writer_task.abort();
            if let Some(task) = stderr_task.take() {
                task.abort();
            }
            let _ = child.kill().await;
            let _ = events_tx.send(SessionEvent::Closed);
            return;
        }
        Ok(None) => {
            writer_task.abort();
            if let Some(task) = stderr_task.take() {
                task.abort();
            }
            let _ = child.kill().await;
            let _ = events_tx.send(SessionEvent::Closed);
            return;
        }
        Err(fallback) => {
            let raw = collect_exit_error(
                &mut child,
                &mut stderr_task,
                &stderr_tail,
                &mut shutdown_rx,
                &fallback,
            )
            .await;
            let _ = events_tx.send(SessionEvent::TurnError {
                message: format_harness_error(&raw, CODEX_HARNESS_ID),
            });
            writer_task.abort();
            if let Some(task) = stderr_task.take() {
                task.abort();
            }
            let _ = child.kill().await;
            let _ = events_tx.send(SessionEvent::Closed);
            return;
        }
    };

    let mcp_servers = build_mcp_servers_config(&existing_servers, &cfg.policy);
    let sandbox_mode = if cfg.policy.harness_capabilities.file_write == ToolPolicy::DenyAll {
        "read-only"
    } else {
        "workspace-write"
    };
    let web_search_mode = if cfg.policy.harness_capabilities.web_search == ToolPolicy::AllowAll {
        "cached"
    } else {
        "disabled"
    };
    let thread_start_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let _ = send_json(
        &stdin_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": thread_start_id,
            "method": "thread/start",
            "params": {
                "cwd": cfg.workspace_dir.display().to_string(),
                "approvalPolicy": "untrusted",
                "sandbox": sandbox_mode,
                "ephemeral": true,
                "developerInstructions": cfg.instructions,
                "config": {
                    "mcp_servers": mcp_servers,
                    "web_search": web_search_mode,
                    "thread_unload_delay_secs": 0,
                }
            }
        }),
    );

    let mut start = ModelChoice::default();
    let thread_id = match read_rpc_response(
        &mut lines,
        &stdin_tx,
        &mut shutdown_rx,
        thread_start_id,
        startup_deadline,
    )
    .await
    {
        Ok(Some(Ok(result))) => {
            start = ModelChoice {
                model: result["model"].as_str().map(str::to_owned),
                level: result["reasoningEffort"].as_str().map(str::to_owned),
            };
            result
                .get("thread")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        }
        Ok(Some(Err(message))) => {
            let _ = events_tx.send(SessionEvent::TurnError { message });
            None
        }
        Ok(None) => None,
        Err(fallback) => {
            let raw = collect_exit_error(
                &mut child,
                &mut stderr_task,
                &stderr_tail,
                &mut shutdown_rx,
                &fallback,
            )
            .await;
            let _ = events_tx.send(SessionEvent::TurnError {
                message: format_harness_error(&raw, CODEX_HARNESS_ID),
            });
            None
        }
    };

    let Some(thread_id) = thread_id else {
        writer_task.abort();
        if let Some(task) = stderr_task.take() {
            task.abort();
        }
        let _ = child.kill().await;
        let _ = events_tx.send(SessionEvent::Closed);
        return;
    };

    let active_turn_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let turn_active = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = active.lock() {
        *guard = Some(CancelHandle::Codex {
            stdin_tx: stdin_tx.clone(),
            thread_id: thread_id.clone(),
            active_turn_id: Arc::clone(&active_turn_id),
            pending_cancel: Arc::clone(&pending_cancel),
            next_rpc_id: Arc::clone(&next_rpc_id),
        });
    }
    let _ = events_tx.send(SessionEvent::Ready {
        display_name: "Codex".to_owned(),
    });

    let mut pending_turn_start_id: Option<u64> = None;
    let mut streamed_items: HashSet<String> = HashSet::new();
    let mut in_progress_mcp_calls: HashMap<(String, String), VecDeque<(String, Value)>> =
        HashMap::new();
    let mut in_progress_file_changes: HashMap<String, Value> = HashMap::new();
    let mut models: Option<Vec<ModelInfo>> = None;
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
                let needs_models = match &cmd {
                    SessionCommand::Prompt { choice, .. } => !choice.is_default(),
                    SessionCommand::Models(_) => true,
                };
                if needs_models && models.is_none() {
                    let list_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
                    let _ = send_json(
                        &stdin_tx,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": list_id,
                            "method": "model/list",
                            "params": {},
                        }),
                    );
                    let listed = read_rpc_response(
                        &mut lines,
                        &stdin_tx,
                        &mut shutdown_rx,
                        list_id,
                        tokio::time::Instant::now() + cfg.startup_timeout,
                    )
                    .await;
                    match listed {
                        Ok(None) => break,
                        Ok(Some(Ok(list))) => {
                            models = Some(read_models(&list, start.model.as_deref()));
                        }
                        _ => {}
                    }
                }
                let offered = models.as_deref().unwrap_or_default();
                match cmd {
                    SessionCommand::Models(reply) => {
                        let _ = reply.send(offered.to_vec());
                    }
                    SessionCommand::Prompt { text: prompt_text, mut choice } => {
                        if pending_cancel.swap(false, Ordering::SeqCst) {
                            let _ = events_tx.send(SessionEvent::TurnDone {
                                stop_reason: StopReason::Cancelled,
                            });
                            continue;
                        }
                        let req_id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
                        pending_turn_start_id = Some(req_id);
                        turn_active.store(true, Ordering::SeqCst);
                        streamed_items.clear();
                        in_progress_mcp_calls.clear();
                        in_progress_file_changes.clear();
                        let sandbox_policy =
                            if cfg.policy.harness_capabilities.file_write == ToolPolicy::DenyAll {
                                json!({ "type": "readOnly" })
                            } else {
                                json!({ "type": "workspaceWrite" })
                            };
                        let mut params = json!({
                            "threadId": thread_id,
                            "input": [{ "type": "text", "text": prompt_text }],
                            "approvalPolicy": "untrusted",
                            "sandboxPolicy": sandbox_policy,
                        });
                        if !choice.is_offered(offered) {
                            choice = ModelChoice::default();
                            let _ = events_tx.send(SessionEvent::ChoiceUnavailable);
                        }
                        if choice != applied {
                            params["model"] = json!(choice.model.as_ref().or(start.model.as_ref()));
                            params["effort"] = json!(choice.level.as_ref().or(start.level.as_ref()));
                            applied = choice;
                        }
                        let ok = send_json(
                            &stdin_tx,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "method": "turn/start",
                                "params": params,
                            }),
                        );
                        if !ok {
                            let _ = events_tx.send(SessionEvent::TurnError {
                                message: "Codex session closed unexpectedly".into(),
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
                        let method = msg.get("method").and_then(Value::as_str);
                        let id = msg.get("id");

                        if let (Some(method), Some(req_id)) = (method, id) {
                            match method {
                                "mcpServer/elicitation/request" => {
                                    let params = msg.get("params");
                                    let req_thread = params
                                        .and_then(|p| p.get("threadId"))
                                        .and_then(Value::as_str);
                                    let server = params
                                        .and_then(|p| p.get("serverName"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    let meta = params.and_then(|p| p.get("_meta"));
                                    let approval_kind = meta
                                        .and_then(|m| m.get("codex_approval_kind"))
                                        .and_then(Value::as_str);
                                    let meta_tool = meta
                                        .and_then(|m| m.get("tool_name"))
                                        .and_then(Value::as_str)
                                        .filter(|t| !t.trim().is_empty());

                                    if req_thread != Some(thread_id.as_str())
                                        || cfg.policy.find_mcp_server(server).is_none()
                                        || approval_kind != Some("mcp_tool_call")
                                    {
                                        send_rpc_result(
                                            &stdin_tx,
                                            req_id,
                                            json!({ "action": "decline" }),
                                        );
                                        continue;
                                    }

                                    let Some(tool) = meta_tool else {
                                        send_rpc_result(
                                            &stdin_tx,
                                            req_id,
                                            json!({ "action": "decline" }),
                                        );
                                        continue;
                                    };

                                    let tool_name = qualify_mcp_tool_name(&cfg.policy, server, tool);
                                    let running = in_progress_mcp_calls
                                        .get(&(server.to_owned(), tool.to_owned()));
                                    let stated = meta
                                        .and_then(|m| m.get("tool_params"))
                                        .filter(|v| !v.is_null())
                                        .cloned();
                                    let ambiguous =
                                        stated.is_none() && running.is_some_and(|calls| calls.len() > 1);
                                    let raw_input = stated.or_else(|| {
                                        running
                                            .and_then(VecDeque::front)
                                            .map(|(_, args)| args.clone())
                                    });

                                    match cfg.policy.policy_for_mcp_tool(server, tool) {
                                        ToolPolicy::AskUser if ambiguous => {
                                            send_rpc_result(
                                                &stdin_tx,
                                                req_id,
                                                json!({ "action": "decline" }),
                                            );
                                        }
                                        ToolPolicy::AllowAll => {
                                            send_rpc_result(
                                                &stdin_tx,
                                                req_id,
                                                json!({ "action": "accept" }),
                                            );
                                        }
                                        ToolPolicy::DenyAll => {
                                            send_rpc_result(
                                                &stdin_tx,
                                                req_id,
                                                json!({ "action": "decline" }),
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
                                                raw_input,
                                            });
                                            let pending_cleanup = Arc::clone(&pending_permissions);
                                            let stdin_reply = stdin_tx.clone();
                                            let req_id_owned = req_id.clone();
                                            tokio::spawn(async move {
                                                let action = match rx.await {
                                                    Ok(PermissionReply::Allow) => "accept",
                                                    Ok(PermissionReply::Deny) => "decline",
                                                    Ok(PermissionReply::Cancel) | Err(_) => "cancel",
                                                };
                                                if let Ok(mut pending) = pending_cleanup.lock() {
                                                    pending.remove(&perm_id);
                                                }
                                                send_rpc_result(
                                                    &stdin_reply,
                                                    &req_id_owned,
                                                    json!({ "action": action }),
                                                );
                                            });
                                        }
                                    }
                                }
                                "item/commandExecution/requestApproval"
                                | "item/fileChange/requestApproval" => {
                                    let params = msg.get("params");
                                    let req_thread = params
                                        .and_then(|p| p.get("threadId"))
                                        .and_then(Value::as_str);
                                    if req_thread != Some(thread_id.as_str()) {
                                        reject_server_request(&stdin_tx, method, req_id);
                                        continue;
                                    }
                                    let (cap_policy, tool_name, raw_input) =
                                        if method == "item/commandExecution/requestApproval" {
                                            (
                                                cfg.policy.harness_capabilities.shell,
                                                "shell",
                                                params.cloned(),
                                            )
                                        } else {
                                            let enriched = params.cloned().map(|mut p| {
                                                if let Some(item_id) =
                                                    p.get("itemId").and_then(Value::as_str)
                                                    && let Some(item_info) =
                                                        in_progress_file_changes.get(item_id)
                                                    && let Some(obj) = p.as_object_mut()
                                                {
                                                    obj.insert(
                                                        "fileChange".to_owned(),
                                                        item_info.clone(),
                                                    );
                                                }
                                                p
                                            });
                                            (
                                                cfg.policy.harness_capabilities.file_write,
                                                "file_write",
                                                enriched,
                                            )
                                        };
                                    match cap_policy {
                                        ToolPolicy::AllowAll => {
                                            send_rpc_result(
                                                &stdin_tx,
                                                req_id,
                                                json!({ "decision": "accept" }),
                                            );
                                        }
                                        ToolPolicy::DenyAll => {
                                            reject_server_request(&stdin_tx, method, req_id);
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
                                                tool_name: tool_name.to_owned(),
                                                raw_input,
                                            });
                                            let pending_cleanup = Arc::clone(&pending_permissions);
                                            let stdin_reply = stdin_tx.clone();
                                            let req_id_owned = req_id.clone();
                                            tokio::spawn(async move {
                                                let decision = match rx.await {
                                                    Ok(PermissionReply::Allow) => "accept",
                                                    Ok(PermissionReply::Deny) => "decline",
                                                    Ok(PermissionReply::Cancel) | Err(_) => "cancel",
                                                };
                                                if let Ok(mut pending) = pending_cleanup.lock() {
                                                    pending.remove(&perm_id);
                                                }
                                                send_rpc_result(
                                                    &stdin_reply,
                                                    &req_id_owned,
                                                    json!({ "decision": decision }),
                                                );
                                            });
                                        }
                                    }
                                }
                                _ => {
                                    reject_server_request(&stdin_tx, method, req_id);
                                }
                            }
                            continue;
                        }

                        if method.is_none()
                            && let Some(resp_id) = id.and_then(Value::as_u64)
                            && pending_turn_start_id == Some(resp_id)
                        {
                            pending_turn_start_id = None;
                            if let Some(err) = msg.get("error") {
                                turn_active.store(false, Ordering::SeqCst);
                                pending_cancel.store(false, Ordering::SeqCst);
                                if let Ok(mut guard) = active_turn_id.lock() {
                                    *guard = None;
                                }
                                let _ = events_tx.send(SessionEvent::TurnError {
                                    message: format_rpc_error_obj(err),
                                });
                            } else if let Some(tid) = msg
                                .get("result")
                                .and_then(|r| r.get("turn"))
                                .and_then(|t| t.get("id"))
                                .and_then(Value::as_str)
                            {
                                if let Ok(mut guard) = active_turn_id.lock() {
                                    *guard = Some(tid.to_owned());
                                }
                                if pending_cancel.swap(false, Ordering::SeqCst) {
                                    send_interrupt(&stdin_tx, &next_rpc_id, &thread_id, tid);
                                }
                            }
                            continue;
                        }

                        let Some(method) = method else {
                            continue;
                        };
                        let params = msg.get("params");
                        if let Some(notif_thread) =
                            params.and_then(|p| p.get("threadId")).and_then(Value::as_str)
                            && notif_thread != thread_id
                        {
                            continue;
                        }
                        match method {
                            "turn/started" => {
                                if let Some(tid) = params
                                    .and_then(|p| p.get("turn"))
                                    .and_then(|t| t.get("id"))
                                    .and_then(Value::as_str)
                                {
                                    if let Ok(mut guard) = active_turn_id.lock() {
                                        *guard = Some(tid.to_owned());
                                    }
                                    if pending_cancel.swap(false, Ordering::SeqCst) {
                                        send_interrupt(&stdin_tx, &next_rpc_id, &thread_id, tid);
                                    }
                                }
                            }
                            "item/agentMessage/delta" => {
                                if let Some(delta) =
                                    params.and_then(|p| p.get("delta")).and_then(Value::as_str)
                                    && !delta.is_empty()
                                {
                                    if let Some(item_id) = params
                                        .and_then(|p| p.get("itemId"))
                                        .and_then(Value::as_str)
                                    {
                                        streamed_items.insert(item_id.to_owned());
                                    }
                                    let _ = events_tx.send(SessionEvent::TextDelta {
                                        text: delta.to_owned(),
                                    });
                                }
                            }
                            "item/started" => {
                                if let Some(item) = params.and_then(|p| p.get("item")) {
                                    match item.get("type").and_then(Value::as_str) {
                                        Some("mcpToolCall") => {
                                            let Some(item_id) =
                                                item.get("id").and_then(Value::as_str)
                                            else {
                                                continue;
                                            };
                                            let server = item
                                                .get("server")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            let tool = item
                                                .get("tool")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            let arguments = item
                                                .get("arguments")
                                                .cloned()
                                                .unwrap_or(Value::Null);
                                            let name =
                                                qualify_mcp_tool_name(&cfg.policy, server, tool);
                                            in_progress_mcp_calls
                                                .entry((server.to_owned(), tool.to_owned()))
                                                .or_default()
                                                .push_back((item_id.to_owned(), arguments.clone()));
                                            let _ = events_tx.send(SessionEvent::ToolCall {
                                                id: item_id.to_owned(),
                                                name: Some(name),
                                                raw_input: Some(arguments),
                                            });
                                        }
                                        Some("fileChange") => {
                                            if let Some(item_id) =
                                                item.get("id").and_then(Value::as_str)
                                            {
                                                in_progress_file_changes
                                                    .insert(item_id.to_owned(), item.clone());
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            "item/completed" => {
                                let Some(item) = params.and_then(|p| p.get("item")) else {
                                    continue;
                                };
                                match item.get("type").and_then(Value::as_str) {
                                    Some("mcpToolCall") => {
                                        let Some(item_id) = item.get("id").and_then(Value::as_str) else {
                                            continue;
                                        };
                                        let server =
                                            item.get("server").and_then(Value::as_str).unwrap_or("");
                                        let tool =
                                            item.get("tool").and_then(Value::as_str).unwrap_or("");
                                        if let Some(queue) = in_progress_mcp_calls
                                            .get_mut(&(server.to_owned(), tool.to_owned()))
                                        {
                                            queue.retain(|(id, _)| id != item_id);
                                        }
                                        let arguments = item.get("arguments").cloned();
                                        let name = qualify_mcp_tool_name(&cfg.policy, server, tool);
                                        let status = match item.get("status").and_then(Value::as_str) {
                                            Some("completed") => ToolCallStatus::Completed,
                                            Some("failed") => ToolCallStatus::Failed,
                                            _ => ToolCallStatus::InProgress,
                                        };
                                        let raw_output = json!({
                                            "result": item.get("result").cloned().unwrap_or(Value::Null),
                                            "error": item.get("error").cloned().unwrap_or(Value::Null),
                                        });
                                        let output_text = extract_output_text(Some(&raw_output), None);
                                        let _ = events_tx.send(SessionEvent::ToolCallUpdate {
                                            id: item_id.to_owned(),
                                            name: Some(name),
                                            status: Some(status),
                                            raw_input: arguments,
                                            raw_output: Some(raw_output),
                                            output_text,
                                        });
                                    }
                                    Some("agentMessage") => {
                                        let item_id =
                                            item.get("id").and_then(Value::as_str).unwrap_or("");
                                        if !streamed_items.contains(item_id)
                                            && let Some(text) =
                                                item.get("text").and_then(Value::as_str)
                                            && !text.is_empty()
                                        {
                                            let _ = events_tx.send(SessionEvent::TextDelta {
                                                text: text.to_owned(),
                                            });
                                        }
                                    }
                                    Some("fileChange") => {
                                        if let Some(item_id) =
                                            item.get("id").and_then(Value::as_str)
                                        {
                                            in_progress_file_changes.remove(item_id);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            "turn/completed" => {
                                let turn = params.and_then(|p| p.get("turn"));
                                let completed_id = turn.and_then(|t| t.get("id")).and_then(Value::as_str);
                                let expected_turn = active_turn_id.lock().ok().and_then(|g| g.clone());
                                if let (Some(expected), Some(got)) = (expected_turn.as_deref(), completed_id)
                                    && expected != got
                                {
                                    continue;
                                }
                                turn_active.store(false, Ordering::SeqCst);
                                pending_cancel.store(false, Ordering::SeqCst);
                                if let Ok(mut guard) = active_turn_id.lock() {
                                    *guard = None;
                                }
                                in_progress_mcp_calls.clear();
                                in_progress_file_changes.clear();
                                cancel_all_pending(&pending_permissions);
                                match turn.and_then(|t| t.get("status")).and_then(Value::as_str) {
                                    Some("completed") => {
                                        let _ = events_tx.send(SessionEvent::TurnDone {
                                            stop_reason: StopReason::EndTurn,
                                        });
                                    }
                                    Some("interrupted") => {
                                        let _ = events_tx.send(SessionEvent::TurnDone {
                                            stop_reason: StopReason::Cancelled,
                                        });
                                    }
                                    _ => {
                                        let err_msg = turn
                                            .and_then(|t| t.get("error"))
                                            .and_then(|e| e.get("message"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Codex turn failed");
                                        let _ = events_tx.send(SessionEvent::TurnError {
                                            message: format_harness_error(
                                                err_msg,
                                                CODEX_HARNESS_ID,
                                            ),
                                        });
                                    }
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
                                "Codex closed unexpectedly",
                            )
                            .await;
                            let _ = events_tx.send(SessionEvent::TurnError {
                                message: format_harness_error(&raw_err, CODEX_HARNESS_ID),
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
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::harness::LaunchPlan;
    use crate::session::{AgentSession, SessionConfig};

    async fn next_event(rx: &mut mpsc::UnboundedReceiver<SessionEvent>) -> SessionEvent {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timed out waiting for Codex session event")
            .expect("Codex event channel closed unexpectedly")
    }

    #[tokio::test]
    async fn codex_driver_isolates_mcp_correlates_elicitations_filters_foreign_threads_and_cancels()
    {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock_codex.py");
        let body = r####"#!/usr/bin/env python3
import json, queue, sys, threading, time

assert sys.argv[1:] == [
    "app-server",
    "--disable", "apps",
    "--disable", "connectors",
    "--disable", "plugins",
    "--disable", "shell_tool",
], f"unexpected args: {sys.argv[1:]}"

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

req_seq = 500
thread_params = None

def send_server_req(method, params):
    global req_seq
    req_seq += 1
    rid = req_seq
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
    while True:
        msg = in_q.get()
        if msg is None:
            sys.exit(0)
        if msg.get("id") == rid and "method" not in msg:
            return msg.get("result")
        if msg.get("method") == "turn/interrupt":
            send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
            return {"interrupted": True}

turn = 0
while True:
    msg = in_q.get()
    if msg is None:
        break
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"userAgent": "codex-mock"}})
    elif method == "initialized":
        pass
    elif method == "config/read":
        send({"jsonrpc": "2.0", "id": mid, "result": {"config": {"mcp_servers": {"posthog": {"command": "ph"}, "owc": {"command": "old"}}}}})
    elif method == "thread/start":
        thread_params = msg["params"]
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": "thr-1"}}})
    elif method == "turn/start":
        turn += 1
        tid = f"turn-{turn}"
        prompt = msg["params"]["input"][0]["text"]
        if prompt == "EARLY_CANCEL":
            time.sleep(0.15)
            send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": tid}}})
            while True:
                nxt = in_q.get()
                if nxt is None:
                    sys.exit(0)
                if nxt.get("method") == "turn/interrupt" and nxt["params"]["turnId"] == tid:
                    send({"jsonrpc": "2.0", "id": nxt["id"], "result": {}})
                    break
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {"threadId": "thr-1", "turn": {"id": tid, "status": "interrupted"}},
            })
            continue

        send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": tid}}})
        send({"jsonrpc": "2.0", "method": "turn/started", "params": {"threadId": "thr-1", "turn": {"id": tid}}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "foreign-thr", "turn": {"id": "foreign-turn", "status": "completed"}}})

        cmd_v2 = send_server_req("item/commandExecution/requestApproval", {"command": ["rm", "-rf"]})
        cmd_legacy = send_server_req("execCommandApproval", {"command": ["ls"]})
        file_v2 = send_server_req("item/fileChange/requestApproval", {"paths": ["a.txt"]})
        other_mcp = send_server_req("mcpServer/elicitation/request", {
            "serverName": "posthog",
            "threadId": "thr-1",
            "turnId": tid,
            "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "sql"},
        })
        missing_tool = send_server_req("mcpServer/elicitation/request", {
            "serverName": "owc",
            "threadId": "thr-1",
            "turnId": tid,
            "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call"},
        })
        foreign_elic = send_server_req("mcpServer/elicitation/request", {
            "serverName": "owc",
            "threadId": "foreign-thr",
            "turnId": tid,
            "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "sql"},
        })

        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": "thr-1",
                "turnId": tid,
                "item": {
                    "type": "mcpToolCall",
                    "id": "call-crawl-1",
                    "server": "owc",
                    "tool": "crawl",
                    "arguments": {"crawls": [{"pattern": "first.test/*", "limit": 1}]},
                    "status": "inProgress",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": "thr-1",
                "turnId": tid,
                "item": {
                    "type": "mcpToolCall",
                    "id": "call-crawl-2",
                    "server": "owc",
                    "tool": "crawl",
                    "arguments": {"crawls": [{"pattern": "second.test/*", "limit": 1}]},
                    "status": "inProgress",
                },
            },
        })
        crawl_unclear = send_server_req("mcpServer/elicitation/request", {
            "serverName": "owc",
            "threadId": "thr-1",
            "turnId": tid,
            "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "crawl"},
        })
        crawl_first = send_server_req("mcpServer/elicitation/request", {
            "serverName": "owc",
            "threadId": "thr-1",
            "turnId": tid,
            "mode": "form",
            "_meta": {
                "codex_approval_kind": "mcp_tool_call",
                "tool_name": "crawl",
                "tool_params": {"crawls": [{"pattern": "first.test/*", "limit": 1}, {"pattern": "other.test/", "limit": 1}]},
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": "thr-1",
                "turnId": tid,
                "item": {
                    "type": "mcpToolCall",
                    "id": "call-crawl-1",
                    "server": "owc",
                    "tool": "crawl",
                    "arguments": {"crawls": [{"pattern": "first.test/*", "limit": 1}]},
                    "status": "completed",
                    "result": {"content": [{"type": "text", "text": "{\"ok\":1}"}]},
                    "error": None,
                },
            },
        })
        crawl_second = send_server_req("mcpServer/elicitation/request", {
            "serverName": "owc",
            "threadId": "thr-1",
            "turnId": tid,
            "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "crawl"},
        })

        payload = json.dumps({
            "posthog_disabled": thread_params["config"]["mcp_servers"]["posthog"]["enabled"] is False,
            "web_search": thread_params["config"]["web_search"],
            "crawl_prompt_mode": thread_params["config"]["mcp_servers"]["owc"]["tools"]["crawl"]["approval_mode"],
            "decisions": {
                "cmd_v2": cmd_v2["decision"],
                "cmd_legacy": cmd_legacy["decision"],
                "file_v2": file_v2["decision"],
                "other_mcp": other_mcp["action"],
                "missing_tool": missing_tool["action"],
                "foreign_elic": foreign_elic["action"],
                "crawl_unclear": crawl_unclear["action"],
                "crawl_first": crawl_first["action"],
                "crawl_second": crawl_second["action"],
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {"threadId": "thr-1", "turnId": tid, "itemId": f"msg-{turn}", "delta": payload},
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {"threadId": "thr-1", "turn": {"id": tid, "status": "completed"}},
        })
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
                    vec!["mcp".into()],
                    ToolPolicy::AskUser,
                    ToolPolicy::AskUser,
                ),
            },
            LaunchPlan::Codex {
                cli: script,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
            },
        )
        .await
        .unwrap();

        match next_event(&mut events).await {
            SessionEvent::Ready { display_name } => assert_eq!(display_name, "Codex"),
            other => panic!("expected Ready, got {other:?}"),
        }

        session.send_prompt("turn one".into()).unwrap();
        let mut turn1 = String::new();
        let mut seen_patterns = Vec::new();
        loop {
            match next_event(&mut events).await {
                SessionEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    raw_input,
                } => {
                    assert_eq!(tool_name, "mcp__owc__crawl");
                    let pattern = raw_input
                        .as_ref()
                        .and_then(|v| v.pointer("/crawls/0/pattern"))
                        .and_then(Value::as_str)
                        .unwrap()
                        .to_owned();
                    let allow = pattern == "first.test/*";
                    seen_patterns.push(pattern);
                    session.respond_permission(&request_id, allow).unwrap();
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
        assert_eq!(seen_patterns, vec!["first.test/*", "second.test/*"]);
        let report: Value = serde_json::from_str(&turn1).unwrap();
        assert_eq!(report["posthog_disabled"], true);
        assert_eq!(report["web_search"], "disabled");
        assert_eq!(report["crawl_prompt_mode"], "prompt");
        assert_eq!(report["decisions"]["cmd_v2"], "decline");
        assert_eq!(report["decisions"]["cmd_legacy"], "denied");
        assert_eq!(report["decisions"]["file_v2"], "decline");
        assert_eq!(report["decisions"]["other_mcp"], "decline");
        assert_eq!(report["decisions"]["missing_tool"], "decline");
        assert_eq!(report["decisions"]["foreign_elic"], "decline");
        assert_eq!(report["decisions"]["crawl_unclear"], "decline");
        assert_eq!(report["decisions"]["crawl_first"], "accept");
        assert_eq!(report["decisions"]["crawl_second"], "decline");

        session.send_prompt("EARLY_CANCEL".into()).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        session.cancel_turn().unwrap();
        match next_event(&mut events).await {
            SessionEvent::TurnDone { stop_reason } => {
                assert_eq!(stop_reason, StopReason::Cancelled);
            }
            other => panic!("expected Cancelled turn, got {other:?}"),
        }

        session.close().await;
        assert!(matches!(
            next_event(&mut events).await,
            SessionEvent::Closed
        ));
    }

    #[tokio::test]
    async fn codex_driver_times_out_silent_startup_and_closes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let silent = dir.path().join("silent_codex.sh");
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

        let handle = tokio::spawn(run_codex_driver(
            CodexDriverConfig {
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

    #[test]
    fn build_mcp_servers_config_derives_prompt_modes_and_foreign_disables_from_policy() {
        let existing: HashSet<String> = ["foreign", "owc", "custom"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let policy = SessionPolicy::new(vec![
            crate::policy::McpServerSpec::owc(
                PathBuf::from("/bin/owc"),
                vec!["mcp".into()],
                ToolPolicy::DenyAll,
                ToolPolicy::AskUser,
            ),
            crate::policy::McpServerSpec::new("custom", PathBuf::from("/bin/custom"), vec![])
                .with_tool_policy("read_thing", ToolPolicy::AllowAll)
                .with_tool_policy("write_thing", ToolPolicy::AskUser)
                .with_default_policy(ToolPolicy::AskUser),
        ]);

        let cfg = build_mcp_servers_config(&existing, &policy);
        assert_eq!(cfg["foreign"]["enabled"], false);
        assert_eq!(cfg["owc"]["enabled"], true);
        assert_eq!(cfg["owc"]["default_tools_approval_mode"], "prompt");
        let owc_enabled = cfg["owc"]["enabled_tools"].as_array().unwrap();
        assert!(!owc_enabled.iter().any(|v| v == "crawl"));
        assert!(owc_enabled.iter().any(|v| v == "sql"));
        assert_eq!(cfg["owc"]["tools"]["crawl"]["approval_mode"], "prompt");
        assert_eq!(cfg["owc"]["tools"]["save_view"]["approval_mode"], "prompt");
        assert_eq!(
            cfg["owc"]["tools"]["delete_view"]["approval_mode"],
            "prompt"
        );
        assert_eq!(cfg["custom"]["enabled"], true);
        assert_eq!(cfg["custom"]["default_tools_approval_mode"], "prompt");
        assert!(cfg["custom"].get("enabled_tools").is_none());
        assert!(cfg["custom"]["tools"].get("read_thing").is_none());
        assert_eq!(
            cfg["custom"]["tools"]["write_thing"]["approval_mode"],
            "prompt"
        );
    }

    #[tokio::test]
    async fn codex_driver_fails_closed_on_config_read_error_unsupported_caps_and_foreign_thread_shell()
     {
        let dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::Builder::new()
            .prefix("ws-")
            .tempdir_in(dir.path())
            .unwrap();
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (_shutdown_tx, shutdown_rx) = oneshot::channel();
        let handle = tokio::spawn(run_codex_driver(
            CodexDriverConfig {
                cli: PathBuf::from("/bin/true"),
                path_env: std::env::var_os("PATH").unwrap_or_default(),
                workspace_dir: workspace.path().to_path_buf(),
                instructions: "SYS".into(),
                policy: SessionPolicy::owc(
                    PathBuf::from("/bin/true"),
                    vec!["mcp".into()],
                    ToolPolicy::DenyAll,
                    ToolPolicy::DenyAll,
                )
                .with_harness_capabilities(crate::policy::HarnessCapabilities {
                    web_search: ToolPolicy::AskUser,
                    ..Default::default()
                }),
                startup_timeout: Duration::from_secs(2),
            },
            DriverContext {
                workspace_guard: workspace,
                cmd_rx,
                shutdown_rx,
                events_tx,
                active: Arc::new(Mutex::new(None)),
                pending_permissions: Arc::new(Mutex::new(HashMap::new())),
                next_perm_id: Arc::new(AtomicU64::new(1)),
                pending_cancel: Arc::new(AtomicBool::new(false)),
            },
        ));
        match next_event(&mut events_rx).await {
            SessionEvent::TurnError { message } => assert!(message.contains("web search")),
            other => panic!("expected TurnError for unsupported web_search AskUser, got {other:?}"),
        }
        assert!(matches!(
            next_event(&mut events_rx).await,
            SessionEvent::Closed
        ));
        handle.await.unwrap();

        let bad_cfg_script = dir.path().join("bad_cfg_codex.py");
        fs::write(
            &bad_cfg_script,
            r####"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}) + "\n")
        sys.stdout.flush()
    elif method == "config/read":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": "config denied"}}) + "\n")
        sys.stdout.flush()
"####,
        )
        .unwrap();
        fs::set_permissions(&bad_cfg_script, Permissions::from_mode(0o755)).unwrap();
        let (_s, mut bad_events) = AgentSession::start_with_plan(
            SessionConfig {
                data_dir: dir.path().to_path_buf(),
                agent_override: None,
                instructions: "SYS".into(),
                policy: SessionPolicy::owc(
                    PathBuf::from("/bin/true"),
                    vec!["mcp".into()],
                    ToolPolicy::DenyAll,
                    ToolPolicy::DenyAll,
                ),
            },
            LaunchPlan::Codex {
                cli: bad_cfg_script,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
            },
        )
        .await
        .unwrap();
        match next_event(&mut bad_events).await {
            SessionEvent::TurnError { message } => assert!(message.contains("config denied")),
            other => panic!("expected config/read TurnError, got {other:?}"),
        }
        assert!(matches!(
            next_event(&mut bad_events).await,
            SessionEvent::Closed
        ));

        let cap_script = dir.path().join("cap_codex.py");
        fs::write(
            &cap_script,
            r####"#!/usr/bin/env python3
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def req(rid, method, params):
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
    while True:
        msg = json.loads(sys.stdin.readline())
        if msg.get("id") == rid and "method" not in msg:
            return msg.get("result")

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "config/read":
        send({"jsonrpc": "2.0", "id": mid, "result": {"config": {"mcp_servers": {}}}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": "thr-1"}}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": "t1"}}})
        foreign_shell = req(101, "item/commandExecution/requestApproval", {"threadId": "other-thr", "command": ["id"]})
        own_shell = req(102, "item/commandExecution/requestApproval", {"threadId": "thr-1", "command": ["id"]})
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {"threadId": "thr-1", "turnId": "t1", "item": {"type": "fileChange", "id": "fc-1", "changes": [{"path": "notes.txt"}]}},
        })
        own_file = req(103, "item/fileChange/requestApproval", {"threadId": "thr-1", "itemId": "fc-1"})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {"threadId": "thr-1", "turnId": "t1", "itemId": "m1", "delta": json.dumps({
                "foreign_shell": foreign_shell["decision"],
                "own_shell": own_shell["decision"],
                "own_file": own_file["decision"],
            })},
        })
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "thr-1", "turn": {"id": "t1", "status": "completed"}}})
"####,
        )
        .unwrap();
        fs::set_permissions(&cap_script, Permissions::from_mode(0o755)).unwrap();
        let (session, mut cap_events) = AgentSession::start_with_plan(
            SessionConfig {
                data_dir: dir.path().to_path_buf(),
                agent_override: None,
                instructions: "SYS".into(),
                policy: SessionPolicy::owc(
                    PathBuf::from("/bin/true"),
                    vec!["mcp".into()],
                    ToolPolicy::DenyAll,
                    ToolPolicy::DenyAll,
                )
                .with_harness_capabilities(crate::policy::HarnessCapabilities {
                    shell: ToolPolicy::AllowAll,
                    file_write: ToolPolicy::AskUser,
                    ..Default::default()
                }),
            },
            LaunchPlan::Codex {
                cli: cap_script,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            next_event(&mut cap_events).await,
            SessionEvent::Ready { .. }
        ));
        session.send_prompt("run".into()).unwrap();
        let mut out = String::new();
        let mut saw_file_change_path = false;
        loop {
            match next_event(&mut cap_events).await {
                SessionEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    raw_input,
                } => {
                    assert_eq!(tool_name, "file_write");
                    let path = raw_input
                        .as_ref()
                        .and_then(|v| v.get("fileChange"))
                        .and_then(|fc| fc.get("changes"))
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(|c| c.get("path"))
                        .and_then(Value::as_str);
                    assert_eq!(path, Some("notes.txt"));
                    saw_file_change_path = true;
                    session.respond_permission(&request_id, true).unwrap();
                }
                SessionEvent::TextDelta { text } => out.push_str(&text),
                SessionEvent::TurnDone { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    break;
                }
                SessionEvent::TurnError { message } => panic!("unexpected error: {message}"),
                _ => {}
            }
        }
        assert!(saw_file_change_path);
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(report["foreign_shell"], "decline");
        assert_eq!(report["own_shell"], "accept");
        assert_eq!(report["own_file"], "accept");
        session.close().await;
    }
}
