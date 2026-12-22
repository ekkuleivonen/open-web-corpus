use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::Agent;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, InitializeRequest, McpServer, McpServerStdio,
    NewSessionRequest, PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome, SessionId,
    SessionModeId, SessionNotification, SessionUpdate, SetSessionModeRequest, StopReason,
    SystemPrompt, TextContent, ToolCallContent, ToolCallStatus,
};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::archive::ensure_private_dir;
use crate::harness::{format_acp_error, plan_agent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKindDecision {
    ReadOnlyOwc,
    CrawlOwc,
    ViewOwc,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPolicy {
    AllowAll,
    DenyAll,
    AskUser,
}

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub data_dir: PathBuf,
    pub agent_override: Option<String>,
    pub owc_exe: PathBuf,
    pub mcp_args: Vec<String>,
    pub instructions: String,
    pub crawl_policy: ToolPolicy,
    pub view_policy: ToolPolicy,
}

#[derive(Clone, Debug, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionEvent {
    Ready {
        display_name: String,
    },
    StatusMessage {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ToolCall {
        id: String,
        name: Option<String>,
        raw_input: Option<serde_json::Value>,
    },
    ToolCallUpdate {
        id: String,
        name: Option<String>,
        status: Option<ToolCallStatus>,
        raw_input: Option<serde_json::Value>,
        raw_output: Option<serde_json::Value>,
        output_text: Option<String>,
    },
    PermissionRequest {
        request_id: String,
        tool_name: String,
        raw_input: Option<serde_json::Value>,
    },
    TurnDone {
        stop_reason: StopReason,
    },
    TurnError {
        message: String,
    },
    Closed,
}

enum SessionCommand {
    Prompt(String),
}

enum PermissionReply {
    Allow,
    Deny,
    Cancel,
}

struct ActiveHandle {
    connection: ConnectionTo<Agent>,
    session_id: SessionId,
    harness_id: String,
}

type PendingPermissions = Arc<Mutex<HashMap<String, oneshot::Sender<PermissionReply>>>>;

pub struct AgentSession {
    cmd_tx: Option<mpsc::UnboundedSender<SessionCommand>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    active: Arc<Mutex<Option<ActiveHandle>>>,
    pending_permissions: PendingPermissions,
    driver_task: Option<JoinHandle<()>>,
}

pub fn normalize_owc_tool_name(name: &str) -> String {
    let trimmed = name.trim();
    if let Some(tool) = trimmed
        .strip_prefix("mcp__owc__")
        .or_else(|| trimmed.strip_prefix("mcp_owc_"))
        .or_else(|| trimmed.strip_prefix("mcp:owc:"))
        .or_else(|| trimmed.strip_prefix("mcp/owc/"))
        .or_else(|| trimmed.strip_prefix("owc__"))
        .or_else(|| trimmed.strip_prefix("owc/"))
        .or_else(|| trimmed.strip_prefix("owc:"))
        .or_else(|| trimmed.strip_prefix("owc."))
        && matches!(
            tool,
            "sql" | "status" | "visualize" | "crawl" | "save_view" | "delete_view"
        )
    {
        return format!("mcp__owc__{tool}");
    }
    trimmed.to_owned()
}

fn meta_is_owc_server(meta: &serde_json::Map<String, serde_json::Value>) -> bool {
    let direct = meta
        .get("mcpServer")
        .or_else(|| meta.get("mcp_server"))
        .or_else(|| meta.get("server"))
        .or_else(|| meta.get("serverName"))
        .or_else(|| meta.get("server_name"))
        .and_then(serde_json::Value::as_str);
    if direct == Some("owc") {
        return true;
    }
    meta.get("mcp")
        .and_then(|mcp| {
            mcp.get("server")
                .or_else(|| mcp.get("serverName"))
                .or_else(|| mcp.get("server_name"))
        })
        .and_then(serde_json::Value::as_str)
        == Some("owc")
}

fn resolve_tool_name(
    name: Option<&str>,
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<String> {
    if let Some(raw) = name.map(str::trim).filter(|n| !n.is_empty()) {
        if matches!(
            raw,
            "sql" | "status" | "visualize" | "crawl" | "save_view" | "delete_view"
        ) && meta.is_some_and(meta_is_owc_server)
        {
            return Some(format!("mcp__owc__{raw}"));
        }
        return Some(normalize_owc_tool_name(raw));
    }
    let cc_name = meta
        .and_then(|m| m.get("claudeCode"))
        .and_then(|cc| cc.get("toolName"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())?;
    Some(normalize_owc_tool_name(cc_name))
}

pub fn classify_tool(name: &str) -> ToolKindDecision {
    let normalized = normalize_owc_tool_name(name);
    match normalized.as_str() {
        "mcp__owc__sql" | "mcp__owc__status" | "mcp__owc__visualize" => {
            ToolKindDecision::ReadOnlyOwc
        }
        "mcp__owc__crawl" => ToolKindDecision::CrawlOwc,
        "mcp__owc__save_view" | "mcp__owc__delete_view" => ToolKindDecision::ViewOwc,
        _ => ToolKindDecision::Other,
    }
}

fn effective_policy(
    decision: ToolKindDecision,
    crawl_policy: ToolPolicy,
    view_policy: ToolPolicy,
) -> ToolPolicy {
    match decision {
        ToolKindDecision::ReadOnlyOwc => ToolPolicy::AllowAll,
        ToolKindDecision::CrawlOwc => crawl_policy,
        ToolKindDecision::ViewOwc => view_policy,
        ToolKindDecision::Other => ToolPolicy::DenyAll,
    }
}

#[derive(Default)]
struct KnownToolCall {
    name: Option<String>,
    raw_input: Option<serde_json::Value>,
}

type KnownTools = Arc<Mutex<HashMap<String, KnownToolCall>>>;

fn meta_is_mcp_tool_call(meta: &serde_json::Map<String, serde_json::Value>) -> bool {
    meta.get("is_mcp_tool_call")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

fn unwrap_mcp_input(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
    raw_input: Option<&serde_json::Value>,
) -> Option<(String, Option<serde_json::Value>)> {
    if !meta.is_some_and(meta_is_mcp_tool_call) {
        return None;
    }
    let obj = raw_input?.as_object()?;
    let server = obj.get("server")?.as_str()?.trim();
    let tool = obj.get("tool")?.as_str()?.trim();
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    let name = if server == "owc" {
        normalize_owc_tool_name(&format!("owc/{tool}"))
    } else {
        format!("mcp__{server}__{tool}")
    };
    let unwrapped = obj.get("arguments").cloned();
    Some((name, unwrapped))
}

fn resolve_tool_call(
    name: Option<&str>,
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
    raw_input: Option<serde_json::Value>,
) -> (Option<String>, Option<serde_json::Value>) {
    if let Some((mcp_name, unwrapped)) = unwrap_mcp_input(meta, raw_input.as_ref()) {
        let resolved_name = resolve_tool_name(name, meta).unwrap_or(mcp_name);
        return (Some(resolved_name), unwrapped.or(raw_input));
    }
    (resolve_tool_name(name, meta), raw_input)
}

fn extract_json_text(value: &serde_json::Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    if let Some(items) = value.as_array() {
        for item in items {
            if let Some(text) = item.get("text").and_then(serde_json::Value::as_str) {
                return Some(text.to_owned());
            }
        }
    }
    if let Some(obj) = value.as_object() {
        if let Some(text) = obj.get("text").and_then(serde_json::Value::as_str) {
            return Some(text.to_owned());
        }
        if let Some(items) = obj.get("content").and_then(serde_json::Value::as_array) {
            for item in items {
                if let Some(text) = item.get("text").and_then(serde_json::Value::as_str) {
                    return Some(text.to_owned());
                }
            }
        }
        if let Some(result) = obj.get("result")
            && !result.is_null()
            && let Some(text) = extract_json_text(result)
        {
            return Some(text);
        }
        if let Some(error) = obj.get("error")
            && !error.is_null()
        {
            if let Some(text) = error.as_str() {
                return Some(text.to_owned());
            }
            if let Some(text) = error.get("message").and_then(serde_json::Value::as_str) {
                return Some(text.to_owned());
            }
        }
    }
    None
}

pub fn extract_output_text(
    raw_output: Option<&serde_json::Value>,
    content: Option<&[ToolCallContent]>,
) -> Option<String> {
    if let Some(raw) = raw_output
        && let Some(text) = extract_json_text(raw)
    {
        return Some(text);
    }
    if let Some(blocks) = content {
        for block in blocks {
            if let ToolCallContent::Content(inner) = block
                && let ContentBlock::Text(text) = &inner.content
            {
                return Some(text.text.clone());
            }
        }
    }
    None
}

fn remember_tool_call(
    known_tools: &KnownTools,
    id: &str,
    name: Option<&String>,
    raw_input: Option<&serde_json::Value>,
) {
    if let Ok(mut guard) = known_tools.lock() {
        let entry = guard.entry(id.to_owned()).or_default();
        if let Some(name) = name {
            entry.name = Some(name.clone());
        }
        if let Some(raw_input) = raw_input {
            entry.raw_input = Some(raw_input.clone());
        }
    }
}

fn lookup_tool_call(
    known_tools: &KnownTools,
    id: &str,
) -> (Option<String>, Option<serde_json::Value>) {
    if let Ok(guard) = known_tools.lock()
        && let Some(entry) = guard.get(id)
    {
        return (entry.name.clone(), entry.raw_input.clone());
    }
    (None, None)
}

fn request_tool_details(
    request: &RequestPermissionRequest,
    known_tools: &KnownTools,
) -> (Option<String>, Option<serde_json::Value>) {
    let (name, raw_input) = resolve_tool_call(
        request.tool_call.fields.name.as_deref(),
        request.tool_call.meta.as_ref(),
        request.tool_call.fields.raw_input.clone(),
    );
    if name.is_some() && raw_input.is_some() {
        return (name, raw_input);
    }
    let (known_name, known_input) =
        lookup_tool_call(known_tools, request.tool_call.tool_call_id.0.as_ref());
    (name.or(known_name), raw_input.or(known_input))
}

fn pick_permission_option(
    request: &RequestPermissionRequest,
    allow: bool,
) -> RequestPermissionOutcome {
    let preferred: &[PermissionOptionKind] = if allow {
        &[PermissionOptionKind::AllowOnce]
    } else {
        &[
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ]
    };
    let found = preferred.iter().find_map(|kind| {
        request
            .options
            .iter()
            .find(|option| option.kind == *kind)
            .map(|option| option.option_id.clone())
    });
    match found {
        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
        None => RequestPermissionOutcome::Cancelled,
    }
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|error| format!("resolving data directory: {error}"))
    }
}

fn cancel_all_pending(pending_permissions: &PendingPermissions) {
    let drained: Vec<_> = match pending_permissions.lock() {
        Ok(mut guard) => guard.drain().map(|(_, tx)| tx).collect(),
        Err(_) => Vec::new(),
    };
    for tx in drained {
        let _ = tx.send(PermissionReply::Cancel);
    }
}

impl AgentSession {
    pub async fn start(
        config: SessionConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<SessionEvent>), String> {
        let data_dir = absolute_path(&config.data_dir)?;
        let workspace_dir = data_dir.join("agents").join("workspace");
        ensure_private_dir(&workspace_dir)?;

        let launch_plan = plan_agent(&data_dir, config.agent_override.as_deref())?;
        let harness_id = launch_plan.harness_id().to_owned();
        let display_name = launch_plan.display_name().to_owned();
        let is_claude = launch_plan.is_claude();

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let active: Arc<Mutex<Option<ActiveHandle>>> = Arc::new(Mutex::new(None));
        let pending_permissions: PendingPermissions = Arc::new(Mutex::new(HashMap::new()));
        let next_perm_id = Arc::new(AtomicU64::new(1));

        let active_driver = Arc::clone(&active);
        let pending_driver = Arc::clone(&pending_permissions);

        let driver_task = tokio::spawn(async move {
            let status_tx = events_tx.clone();
            let resolved = match launch_plan
                .resolve(|text| {
                    let _ = status_tx.send(SessionEvent::StatusMessage { text });
                })
                .await
            {
                Ok(resolved) => resolved,
                Err(message) => {
                    let _ = events_tx.send(SessionEvent::TurnError { message });
                    let _ = events_tx.send(SessionEvent::Closed);
                    return;
                }
            };

            let mcp_server =
                McpServer::Stdio(McpServerStdio::new("owc", config.owc_exe).args(config.mcp_args));
            let crawl_policy = config.crawl_policy;
            let view_policy = config.view_policy;
            let instructions = config.instructions;

            let events_tx_notif = events_tx.clone();
            let events_tx_perm = events_tx.clone();
            let pending_perm_handler = Arc::clone(&pending_driver);
            let perm_counter = Arc::clone(&next_perm_id);
            let events_tx_conn = events_tx.clone();
            let active_conn = Arc::clone(&active_driver);

            let harness_id_conn = harness_id.clone();
            let known_tools: KnownTools = Arc::new(Mutex::new(HashMap::new()));
            let known_tools_notif = Arc::clone(&known_tools);
            let known_tools_perm = Arc::clone(&known_tools);

            let result = agent_client_protocol::Client
                .v1()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        match notification.update {
                            SessionUpdate::AgentMessageChunk(chunk) => {
                                if let ContentBlock::Text(text) = chunk.content {
                                    let _ = events_tx_notif
                                        .send(SessionEvent::TextDelta { text: text.text });
                                }
                            }
                            SessionUpdate::ToolCall(tc) => {
                                let id = tc.tool_call_id.0.to_string();
                                let (name, raw_input) = resolve_tool_call(
                                    tc.name.as_deref(),
                                    tc.meta.as_ref(),
                                    tc.raw_input,
                                );
                                remember_tool_call(
                                    &known_tools_notif,
                                    &id,
                                    name.as_ref(),
                                    raw_input.as_ref(),
                                );
                                let _ = events_tx_notif.send(SessionEvent::ToolCall {
                                    id,
                                    name,
                                    raw_input,
                                });
                            }
                            SessionUpdate::ToolCallUpdate(tcu) => {
                                let id = tcu.tool_call_id.0.to_string();
                                let (name, raw_input) = resolve_tool_call(
                                    tcu.fields.name.as_deref(),
                                    tcu.meta.as_ref(),
                                    tcu.fields.raw_input,
                                );
                                remember_tool_call(
                                    &known_tools_notif,
                                    &id,
                                    name.as_ref(),
                                    raw_input.as_ref(),
                                );
                                let (known_name, _) = lookup_tool_call(&known_tools_notif, &id);
                                let output_text = extract_output_text(
                                    tcu.fields.raw_output.as_ref(),
                                    tcu.fields.content.as_deref(),
                                );
                                let _ = events_tx_notif.send(SessionEvent::ToolCallUpdate {
                                    id,
                                    name: name.or(known_name),
                                    status: tcu.fields.status,
                                    raw_input,
                                    raw_output: tcu.fields.raw_output,
                                    output_text,
                                });
                            }
                            _ => {}
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder, connection| {
                        let (tool_name, raw_input) =
                            request_tool_details(&request, &known_tools_perm);
                        let decision = tool_name
                            .as_deref()
                            .map(classify_tool)
                            .unwrap_or(ToolKindDecision::Other);
                        match effective_policy(decision, crawl_policy, view_policy) {
                            ToolPolicy::AllowAll => responder.respond(
                                RequestPermissionResponse::new(pick_permission_option(
                                    &request, true,
                                )),
                            ),
                            ToolPolicy::DenyAll => responder.respond(
                                RequestPermissionResponse::new(pick_permission_option(
                                    &request, false,
                                )),
                            ),
                            ToolPolicy::AskUser => {
                                let id = format!(
                                    "perm-{}",
                                    perm_counter.fetch_add(1, Ordering::Relaxed)
                                );
                                let (tx, rx) = oneshot::channel::<PermissionReply>();
                                if let Ok(mut pending) = pending_perm_handler.lock() {
                                    pending.insert(id.clone(), tx);
                                }
                                let fallback_name = match decision {
                                    ToolKindDecision::ViewOwc => "mcp__owc__save_view",
                                    _ => "mcp__owc__crawl",
                                };
                                let _ = events_tx_perm.send(SessionEvent::PermissionRequest {
                                    request_id: id.clone(),
                                    tool_name: tool_name
                                        .unwrap_or_else(|| fallback_name.to_owned()),
                                    raw_input,
                                });
                                let pending_cleanup = Arc::clone(&pending_perm_handler);
                                connection.spawn(async move {
                                    let outcome = match rx.await {
                                        Ok(PermissionReply::Allow) => {
                                            pick_permission_option(&request, true)
                                        }
                                        Ok(PermissionReply::Deny) => {
                                            pick_permission_option(&request, false)
                                        }
                                        Ok(PermissionReply::Cancel) | Err(_) => {
                                            RequestPermissionOutcome::Cancelled
                                        }
                                    };
                                    if let Ok(mut pending) = pending_cleanup.lock() {
                                        pending.remove(&id);
                                    }
                                    let _ = responder
                                        .respond(RequestPermissionResponse::new(outcome));
                                    Ok(())
                                })
                            }
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(
                    resolved.agent,
                    |connection: ConnectionTo<Agent>| async move {
                        let init = connection
                            .send_request(InitializeRequest::new(ProtocolVersion::V1))
                            .block_task()
                            .await?;
                        let supports_system_prompt = init
                            .agent_capabilities
                            .session_capabilities
                            .system_prompt
                            .is_some();

                        let mut session_req = NewSessionRequest::new(workspace_dir);
                        session_req.mcp_servers = vec![mcp_server];
                        if supports_system_prompt {
                            session_req.system_prompt = Some(SystemPrompt::new(vec![
                                ContentBlock::Text(TextContent::new(instructions.clone())),
                            ]));
                        }
                        if is_claude {
                            let mut meta = serde_json::Map::new();
                            meta.insert(
                                "claudeCode".into(),
                                serde_json::json!({
                                    "options": {
                                        "tools": []
                                    }
                                }),
                            );
                            session_req.meta = Some(meta);
                        }

                        let session = connection.send_request(session_req).block_task().await?;
                        if let Some(modes) = session.modes.as_ref() {
                            let desired = ["default", "read-only"].into_iter().find_map(|id| {
                                let candidate = SessionModeId::new(id);
                                modes
                                    .available_modes
                                    .iter()
                                    .any(|m| m.id == candidate)
                                    .then_some(candidate)
                            });
                            if let Some(target) = desired
                                && modes.current_mode_id != target
                            {
                                connection
                                    .send_request(SetSessionModeRequest::new(
                                        session.session_id.clone(),
                                        target,
                                    ))
                                    .block_task()
                                    .await?;
                            }
                        }

                        let session_id = session.session_id;
                        if let Ok(mut guard) = active_conn.lock() {
                            *guard = Some(ActiveHandle {
                                connection: connection.clone(),
                                session_id: session_id.clone(),
                                harness_id: harness_id_conn.clone(),
                            });
                        }
                        let _ = events_tx_conn.send(SessionEvent::Ready { display_name });

                        let mut first_turn = true;
                        loop {
                            let next_cmd = tokio::select! {
                                biased;
                                _ = &mut shutdown_rx => break,
                                _ = connection.terminated() => break,
                                cmd = cmd_rx.recv() => cmd,
                            };
                            let Some(cmd) = next_cmd else {
                                break;
                            };
                            match cmd {
                                SessionCommand::Prompt(prompt_text) => {
                                    let text = if first_turn {
                                        first_turn = false;
                                        if supports_system_prompt {
                                            prompt_text
                                        } else {
                                            format!("{instructions}\n\nQuestion:\n{prompt_text}")
                                        }
                                    } else {
                                        prompt_text
                                    };
                                    let prompt_fut = connection
                                        .send_request(PromptRequest::new(
                                            session_id.clone(),
                                            vec![ContentBlock::Text(TextContent::new(text))],
                                        ))
                                        .block_task();
                                    tokio::select! {
                                        biased;
                                        _ = &mut shutdown_rx => break,
                                        resp = prompt_fut => {
                                            match resp {
                                                Ok(prompt_resp) => {
                                                    let _ = events_tx_conn.send(SessionEvent::TurnDone {
                                                        stop_reason: prompt_resp.stop_reason,
                                                    });
                                                }
                                                Err(error) => {
                                                    if connection.termination().is_some() {
                                                        return Err(error);
                                                    }
                                                    let _ = events_tx_conn.send(SessionEvent::TurnError {
                                                        message: format_acp_error(&error, &harness_id_conn),
                                                    });
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Ok(())
                    },
                )
                .await;

            if let Ok(mut guard) = active_driver.lock() {
                *guard = None;
            }
            cancel_all_pending(&pending_driver);
            if let Err(error) = result {
                let _ = events_tx.send(SessionEvent::TurnError {
                    message: format_acp_error(&error, &harness_id),
                });
            }
            let _ = events_tx.send(SessionEvent::Closed);
        });

        Ok((
            Self {
                cmd_tx: Some(cmd_tx),
                shutdown_tx: Some(shutdown_tx),
                active,
                pending_permissions,
                driver_task: Some(driver_task),
            },
            events_rx,
        ))
    }

    pub fn send_prompt(&self, text: String) -> Result<(), String> {
        let Some(tx) = &self.cmd_tx else {
            return Err("AI session is closed".into());
        };
        tx.send(SessionCommand::Prompt(text))
            .map_err(|_| "AI session is closed".to_owned())
    }

    pub fn respond_permission(&self, request_id: &str, allow: bool) -> Result<(), String> {
        let tx = {
            let mut guard = self
                .pending_permissions
                .lock()
                .map_err(|_| "permission state unavailable".to_owned())?;
            guard.remove(request_id)
        };
        let Some(tx) = tx else {
            return Err(format!("unknown permission request: {request_id}"));
        };
        let reply = if allow {
            PermissionReply::Allow
        } else {
            PermissionReply::Deny
        };
        tx.send(reply)
            .map_err(|_| format!("permission request already closed: {request_id}"))
    }

    pub fn cancel_turn(&self) -> Result<(), String> {
        cancel_all_pending(&self.pending_permissions);
        let guard = self
            .active
            .lock()
            .map_err(|_| "session state unavailable".to_owned())?;
        if let Some(handle) = guard.as_ref() {
            handle
                .connection
                .send_notification(CancelNotification::new(handle.session_id.clone()))
                .map_err(|error| format_acp_error(&error, &handle.harness_id))?;
            return Ok(());
        }
        if self.cmd_tx.as_ref().is_none_or(|tx| tx.is_closed()) {
            return Err("AI session is closed".into());
        }
        Ok(())
    }

    pub async fn close(mut self) {
        cancel_all_pending(&self.pending_permissions);
        self.cmd_tx.take();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.driver_task.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        cancel_all_pending(&self.pending_permissions);
        self.cmd_tx.take();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.driver_task.take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_classify_recognize_view_tools() {
        for variant in [
            "mcp__owc__save_view",
            "mcp_owc_save_view",
            "mcp:owc:save_view",
            "mcp/owc/save_view",
            "owc__save_view",
            "owc/save_view",
            "owc:save_view",
            "owc.save_view",
        ] {
            assert_eq!(normalize_owc_tool_name(variant), "mcp__owc__save_view");
            assert_eq!(classify_tool(variant), ToolKindDecision::ViewOwc);
        }
        for variant in [
            "mcp__owc__delete_view",
            "mcp_owc_delete_view",
            "owc/delete_view",
            "owc:delete_view",
        ] {
            assert_eq!(normalize_owc_tool_name(variant), "mcp__owc__delete_view");
            assert_eq!(classify_tool(variant), ToolKindDecision::ViewOwc);
        }
        assert_eq!(classify_tool("save_view"), ToolKindDecision::Other);
        assert_eq!(classify_tool("delete_view"), ToolKindDecision::Other);
        assert_eq!(
            classify_tool("mcp__other__save_view"),
            ToolKindDecision::Other
        );
    }

    #[test]
    fn resolve_tool_name_qualifies_owc_view_tools_from_server_meta() {
        let mut meta = serde_json::Map::new();
        meta.insert("mcpServer".into(), serde_json::json!("owc"));
        assert_eq!(
            resolve_tool_name(Some("save_view"), Some(&meta)).as_deref(),
            Some("mcp__owc__save_view")
        );
        assert_eq!(
            resolve_tool_name(Some("delete_view"), Some(&meta)).as_deref(),
            Some("mcp__owc__delete_view")
        );
        assert_eq!(
            resolve_tool_name(Some("save_view"), None).as_deref(),
            Some("save_view")
        );
    }

    #[test]
    fn effective_policy_gates_crawl_and_view_independently() {
        assert_eq!(
            effective_policy(
                ToolKindDecision::ReadOnlyOwc,
                ToolPolicy::DenyAll,
                ToolPolicy::DenyAll,
            ),
            ToolPolicy::AllowAll
        );
        assert_eq!(
            effective_policy(
                ToolKindDecision::ViewOwc,
                ToolPolicy::DenyAll,
                ToolPolicy::AllowAll,
            ),
            ToolPolicy::AllowAll
        );
        assert_eq!(
            effective_policy(
                ToolKindDecision::ViewOwc,
                ToolPolicy::AllowAll,
                ToolPolicy::DenyAll,
            ),
            ToolPolicy::DenyAll
        );
        assert_eq!(
            effective_policy(
                ToolKindDecision::ViewOwc,
                ToolPolicy::DenyAll,
                ToolPolicy::AskUser,
            ),
            ToolPolicy::AskUser
        );
        assert_eq!(
            effective_policy(
                ToolKindDecision::CrawlOwc,
                ToolPolicy::AskUser,
                ToolPolicy::DenyAll,
            ),
            ToolPolicy::AskUser
        );
        assert_eq!(
            effective_policy(
                ToolKindDecision::Other,
                ToolPolicy::AllowAll,
                ToolPolicy::AllowAll,
            ),
            ToolPolicy::DenyAll
        );
    }
}
