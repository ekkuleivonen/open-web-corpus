use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agent_client_protocol::v1::schema::{StopReason, ToolCallStatus};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::harness::{PI_HARNESS_ID, format_harness_error};
use crate::models::{ModelChoice, ModelInfo};
use crate::policy::{HarnessCapabilities, SessionPolicy, ToolPolicy};
use crate::session::{
    CancelHandle, DriverContext, PermissionReply, SessionCommand, SessionEvent, cancel_all_pending,
    extract_json_text,
};
use crate::stdio::{collect_exit_error, spawn_stderr_tail, spawn_stdin_writer};

pub(crate) const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const EXTENSION: &str = include_str!("pi_extension.js");
const APPROVAL_TITLE: &str = "owc-tool-call";
const SERVER_SUFFIX: &str = "_app";
const STATE_REQUEST: &str = "owc-state";
const PROMPT_REQUEST: &str = "owc-prompt";
const MODELS_REQUEST: &str = "owc-models";

pub(crate) struct PiDriverConfig {
    pub cli: PathBuf,
    pub path_env: OsString,
    pub workspace_dir: PathBuf,
    pub instructions: String,
    pub policy: SessionPolicy,
    pub startup_timeout: Duration,
}

fn send_json(stdin_tx: &mpsc::UnboundedSender<String>, value: &Value) -> bool {
    stdin_tx.send(value.to_string()).is_ok()
}

pub(crate) fn send_abort(stdin_tx: &mpsc::UnboundedSender<String>) {
    send_json(stdin_tx, &json!({ "type": "abort" }));
}

fn send_confirmed(stdin_tx: &mpsc::UnboundedSender<String>, id: &Value, confirmed: bool) {
    send_json(
        stdin_tx,
        &json!({ "type": "extension_ui_response", "id": id, "confirmed": confirmed }),
    );
}

fn model_id(model: &Value) -> Option<String> {
    Some(format!(
        "{}/{}",
        model["provider"].as_str()?,
        model["id"].as_str()?
    ))
}

fn read_models(data: &Value) -> Vec<ModelInfo> {
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let id = model_id(model)?;
            let levels = ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
                .into_iter()
                .filter(|level| match model["thinkingLevelMap"].get(level) {
                    Some(sent) => sent.is_string(),
                    None => !matches!(*level, "xhigh" | "max"),
                })
                .filter(|_| model["reasoning"] == true)
                .map(str::to_owned)
                .collect();
            Some(ModelInfo {
                name: model["name"].as_str().unwrap_or(&id).to_owned(),
                is_default: false,
                id,
                levels,
            })
        })
        .collect()
}

fn send_choice(
    stdin_tx: &mpsc::UnboundedSender<String>,
    choice: &ModelChoice,
    start: &ModelChoice,
) {
    if let Some((provider, model)) = choice
        .model
        .as_ref()
        .or(start.model.as_ref())
        .and_then(|id| id.split_once('/'))
    {
        send_json(
            stdin_tx,
            &json!({ "type": "set_model", "provider": provider, "modelId": model }),
        );
    }
    if let Some(level) = choice.level.as_ref().or(start.level.as_ref()) {
        send_json(
            stdin_tx,
            &json!({ "type": "set_thinking_level", "level": level }),
        );
    }
}

fn session_tool(policy: &SessionPolicy, name: &str) -> Option<String> {
    policy.mcp_servers.iter().find_map(|server| {
        let tool = name.strip_prefix(&format!("mcp__{}{SERVER_SUFFIX}__", server.name))?;
        server
            .allows_tool_name(tool)
            .then(|| SessionPolicy::qualify_mcp_tool(&server.name, tool))
    })
}

fn offered_tools(policy: &SessionPolicy) -> String {
    let mut tools = Vec::new();
    for server in &policy.mcp_servers {
        for tool in server.enabled_tools() {
            tools.push(format!("mcp__{}{SERVER_SUFFIX}__{tool}", server.name));
        }
    }
    tools.join(",")
}

fn write_session_files(
    policy: &SessionPolicy,
    instructions: &str,
) -> Result<(tempfile::TempDir, PathBuf, PathBuf), String> {
    let dir = tempfile::Builder::new()
        .prefix("owc-pi-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|error| format!("creating temporary Pi config directory: {error}"))?;
    let servers: Map<String, Value> = policy
        .mcp_servers
        .iter()
        .map(|server| {
            (
                format!("{}{SERVER_SUFFIX}", server.name),
                json!({
                    "command": server.command.display().to_string(),
                    "args": server.args,
                }),
            )
        })
        .collect();
    let session = json!({ "title": APPROVAL_TITLE, "servers": servers });
    let extension = dir.path().join("owc.js");
    let prompt = dir.path().join("instructions.txt");
    for (path, text) in [
        (
            &extension,
            format!("const session = {session};\n{EXTENSION}"),
        ),
        (&prompt, instructions.to_owned()),
    ] {
        fs::write(path, text).map_err(|error| format!("writing Pi session files: {error}"))?;
        fs::set_permissions(path, Permissions::from_mode(0o600))
            .map_err(|error| format!("securing Pi session files: {error}"))?;
    }
    Ok((dir, extension, prompt))
}

pub(crate) async fn run_pi_driver(cfg: PiDriverConfig, ctx: DriverContext) {
    let events_tx = ctx.events_tx.clone();
    if let Err(message) = drive(cfg, ctx).await {
        let _ = events_tx.send(SessionEvent::TurnError {
            message: format_harness_error(&message, PI_HARNESS_ID),
        });
    }
    let _ = events_tx.send(SessionEvent::Closed);
}

async fn drive(cfg: PiDriverConfig, ctx: DriverContext) -> Result<(), String> {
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
    if cfg.policy.harness_capabilities != HarnessCapabilities::default() {
        return Err("Pi’s own tools can’t be used in OWC sessions.".into());
    }
    let (_session_dir, extension, prompt) = write_session_files(&cfg.policy, &cfg.instructions)?;
    let mut child = Command::new(&cfg.cli)
        .args(["--mode", "rpc", "--no-session", "--no-approve"])
        .args([
            "--no-extensions",
            "--extension",
            "builtin:mcp",
            "--extension",
        ])
        .arg(&extension)
        .args(["--no-skills", "--no-prompt-templates", "--no-themes"])
        .args(["--no-context-files", "--tools"])
        .arg(offered_tools(&cfg.policy))
        .arg("--append-system-prompt")
        .arg(&prompt)
        .current_dir(&cfg.workspace_dir)
        .env("PATH", &cfg.path_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("starting Pi: {error}"))?;
    let child_stdin = child.stdin.take().ok_or("Pi stdin unavailable")?;
    let child_stdout = child.stdout.take().ok_or("Pi stdout unavailable")?;
    let (stderr_tail, mut stderr_task) = spawn_stderr_tail(child.stderr.take());
    let (stdin_tx, writer_task) = spawn_stdin_writer(child_stdin);
    let mut lines = BufReader::new(child_stdout).lines();

    for (id, request) in [
        (MODELS_REQUEST, "get_available_models"),
        (STATE_REQUEST, "get_state"),
    ] {
        send_json(&stdin_tx, &json!({ "id": id, "type": request }));
    }
    let startup_deadline = tokio::time::Instant::now() + cfg.startup_timeout;
    let cancelled = Arc::new(AtomicBool::new(false));
    let turn_active = Arc::new(AtomicBool::new(false));
    let mut ready = false;
    let mut turn_error: Option<String> = None;
    let mut models: Vec<ModelInfo> = Vec::new();
    let mut start = ModelChoice::default();
    let mut applied = ModelChoice::default();

    let outcome = loop {
        let is_turn_active = turn_active.load(Ordering::SeqCst);
        let line = tokio::select! {
            biased;
            _ = &mut shutdown_rx => break Ok(()),
            () = tokio::time::sleep_until(startup_deadline), if !ready => {
                break Err("Pi timed out during startup".to_owned());
            }
            cmd = cmd_rx.recv(), if ready && !is_turn_active => {
                let (text, mut choice) = match cmd {
                    Some(SessionCommand::Prompt { text, choice }) => (text, choice),
                    Some(SessionCommand::Models(reply)) => {
                        let _ = reply.send(models.clone());
                        continue;
                    }
                    None => break Ok(()),
                };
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
                    send_choice(&stdin_tx, &choice, &start);
                    applied = choice;
                }
                cancelled.store(false, Ordering::SeqCst);
                turn_active.store(true, Ordering::SeqCst);
                turn_error = None;
                let message = if text.starts_with('/') { format!(" {text}") } else { text };
                send_json(
                    &stdin_tx,
                    &json!({ "id": PROMPT_REQUEST, "type": "prompt", "message": message }),
                );
                continue;
            }
            line = lines.next_line() => line,
        };
        let Ok(Some(raw)) = line else {
            if ready && !is_turn_active {
                break Ok(());
            }
            break Err(collect_exit_error(
                &mut child,
                &mut stderr_task,
                &stderr_tail,
                &mut shutdown_rx,
                "Pi closed unexpectedly",
            )
            .await);
        };
        let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let text_at = |pointer: &str| msg.pointer(pointer).and_then(Value::as_str);
        match text_at("/type") {
            Some("response") => {
                let failed = msg["success"] != true;
                let error = text_at("/error").unwrap_or("Pi refused the request");
                match text_at("/id") {
                    Some(MODELS_REQUEST) => models = read_models(&msg["data"]),
                    Some(STATE_REQUEST) if failed => break Err(error.to_owned()),
                    Some(STATE_REQUEST) => {
                        start = ModelChoice {
                            model: model_id(&msg["data"]["model"]),
                            level: text_at("/data/thinkingLevel").map(str::to_owned),
                        };
                        for model in &mut models {
                            model.is_default = start.model.as_ref() == Some(&model.id);
                        }
                        ready = true;
                        if let Ok(mut guard) = active.lock() {
                            *guard = Some(CancelHandle::Pi {
                                stdin_tx: stdin_tx.clone(),
                                cancelled: Arc::clone(&cancelled),
                                turn_active: Arc::clone(&turn_active),
                                pending_cancel: Arc::clone(&pending_cancel),
                            });
                        }
                        let _ = events_tx.send(SessionEvent::Ready {
                            display_name: "Pi".to_owned(),
                        });
                    }
                    Some(PROMPT_REQUEST) if failed => {
                        turn_active.store(false, Ordering::SeqCst);
                        let _ = events_tx.send(SessionEvent::TurnError {
                            message: format_harness_error(error, PI_HARNESS_ID),
                        });
                    }
                    _ => {}
                }
            }
            Some("message_update") => {
                if text_at("/assistantMessageEvent/type") == Some("text_delta")
                    && let Some(text) = text_at("/assistantMessageEvent/delta")
                    && !text.is_empty()
                {
                    let _ = events_tx.send(SessionEvent::TextDelta {
                        text: text.to_owned(),
                    });
                }
            }
            Some("message_end") if text_at("/message/role") == Some("assistant") => {
                turn_error = (text_at("/message/stopReason") == Some("error")).then(|| {
                    text_at("/message/errorMessage")
                        .unwrap_or("Pi turn failed")
                        .to_owned()
                });
            }
            Some("tool_execution_start") => {
                if let (Some(id), Some(name)) = (text_at("/toolCallId"), text_at("/toolName")) {
                    let _ = events_tx.send(SessionEvent::ToolCall {
                        id: id.to_owned(),
                        name: Some(
                            session_tool(&cfg.policy, name).unwrap_or_else(|| name.to_owned()),
                        ),
                        raw_input: msg.get("args").cloned(),
                    });
                }
            }
            Some("tool_execution_end") => {
                if let (Some(id), Some(name)) = (text_at("/toolCallId"), text_at("/toolName")) {
                    let raw_output = msg.get("result").cloned();
                    let _ = events_tx.send(SessionEvent::ToolCallUpdate {
                        id: id.to_owned(),
                        name: Some(
                            session_tool(&cfg.policy, name).unwrap_or_else(|| name.to_owned()),
                        ),
                        status: Some(if msg["isError"] == true {
                            ToolCallStatus::Failed
                        } else {
                            ToolCallStatus::Completed
                        }),
                        raw_input: None,
                        output_text: raw_output.as_ref().and_then(extract_json_text),
                        raw_output,
                    });
                }
            }
            Some("extension_ui_request") => {
                let id = msg["id"].clone();
                match text_at("/method") {
                    Some("confirm") => {}
                    Some("select" | "input" | "editor") => {
                        send_json(
                            &stdin_tx,
                            &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                        );
                        continue;
                    }
                    _ => continue,
                }
                let call = (text_at("/title") == Some(APPROVAL_TITLE))
                    .then(|| text_at("/message"))
                    .flatten()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok());
                let tool = call
                    .as_ref()
                    .and_then(|call| call["tool"].as_str())
                    .and_then(|name| session_tool(&cfg.policy, name));
                let (Some(call), Some(tool_name)) = (call, tool) else {
                    send_confirmed(&stdin_tx, &id, false);
                    continue;
                };
                match cfg.policy.evaluate_tool(&tool_name) {
                    ToolPolicy::AllowAll => send_confirmed(&stdin_tx, &id, true),
                    ToolPolicy::DenyAll => send_confirmed(&stdin_tx, &id, false),
                    ToolPolicy::AskUser if cancelled.load(Ordering::SeqCst) => {
                        send_confirmed(&stdin_tx, &id, false);
                    }
                    ToolPolicy::AskUser => {
                        let request_id =
                            format!("perm-{}", next_perm_id.fetch_add(1, Ordering::Relaxed));
                        let (tx, rx) = oneshot::channel::<PermissionReply>();
                        if let Ok(mut pending) = pending_permissions.lock() {
                            pending.insert(request_id.clone(), tx);
                        }
                        let _ = events_tx.send(SessionEvent::PermissionRequest {
                            request_id,
                            tool_name,
                            raw_input: Some(call["input"].clone()),
                        });
                        let stdin_reply = stdin_tx.clone();
                        tokio::spawn(async move {
                            let allowed = matches!(rx.await, Ok(PermissionReply::Allow));
                            send_confirmed(&stdin_reply, &id, allowed);
                        });
                    }
                }
            }
            Some("agent_settled") if is_turn_active => {
                turn_active.store(false, Ordering::SeqCst);
                cancel_all_pending(&pending_permissions);
                let stopped = cancelled.swap(false, Ordering::SeqCst) || msg["aborted"] == true;
                let _ = events_tx.send(match turn_error.take() {
                    _ if stopped => SessionEvent::TurnDone {
                        stop_reason: StopReason::Cancelled,
                    },
                    Some(error) => SessionEvent::TurnError {
                        message: format_harness_error(&error, PI_HARNESS_ID),
                    },
                    None => SessionEvent::TurnDone {
                        stop_reason: StopReason::EndTurn,
                    },
                });
            }
            _ => {}
        }
    };

    if let Ok(mut guard) = active.lock() {
        *guard = None;
    }
    cancel_all_pending(&pending_permissions);
    writer_task.abort();
    let _ = writer_task.await;
    if tokio::time::timeout(EXIT_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    if let Some(task) = stderr_task.take() {
        task.abort();
    }
    outcome
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    use super::*;

    const MOCK: &str = r####"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
after = lambda flag: args[args.index(flag) + 1]
extension = [args[i + 1] for i, a in enumerate(args) if a == "--extension"][1]
session = json.loads(open(extension).readline().removeprefix("const session = ").rstrip(";\n"))

def send(**record):
    print(json.dumps(record), flush=True)

def receive():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)

def ask(tool, title=session["title"]):
    send(type="extension_ui_request", id=tool, method="confirm", title=title,
         message=json.dumps({"tool": tool, "input": {"q": tool}}))
    aborted = False
    while True:
        reply = receive()
        if reply["type"] == "abort":
            aborted = True
        elif reply.get("id") == tool:
            return "aborted" if aborted and not reply["confirmed"] else reply["confirmed"]

while True:
    command = receive()
    if command["type"] == "get_state":
        send(type="response", id=command["id"], success=True)
    if command["type"] != "prompt":
        continue
    text = command["message"]
    if text == "SIGNED_OUT":
        send(type="response", id=command["id"], success=False, error="No API key found for the selected model.")
        continue
    send(type="response", id=command["id"], success=True)
    if text == "STOP":
        decision = ask("mcp__owc_app__crawl")
        while decision is False:
            decision = "aborted" if receive()["type"] == "abort" else False
        send(type="agent_settled", aborted=decision == "aborted")
        continue
    if text == "FAIL":
        send(type="message_end", message={"role": "assistant", "stopReason": "error", "errorMessage": "model is overloaded"})
        send(type="agent_settled", aborted=False)
        continue
    report = {
        "text": text,
        "decisions": [ask("mcp__owc_app__sql"), ask("mcp__owc_app__crawl"), ask("mcp__owc__sql"), ask("bash"),
                      ask("mcp__owc_app__other"), ask("mcp__owc_app__status", "Another extension")],
        "flags": [f for f in ["--no-session", "--no-approve", "--no-extensions", "--no-skills",
                              "--no-prompt-templates", "--no-context-files"] if f not in args],
        "tools": sorted(after("--tools").split(",")),
        "servers": session["servers"],
        "instructions": open(after("--append-system-prompt")).read(),
    }
    send(type="tool_execution_start", toolCallId="t1", toolName="mcp__owc_app__sql", args={"query": "SELECT 1"})
    send(type="tool_execution_end", toolCallId="t1", toolName="mcp__owc_app__sql", isError=False,
         result={"content": [{"type": "text", "text": "one row"}]})
    send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": json.dumps(report)})
    send(type="message_end", message={"role": "assistant", "stopReason": "stop"})
    send(type="agent_settled", aborted=False)
"####;

    struct Pi {
        _dir: tempfile::TempDir,
        session: crate::session::AgentSession,
        events: mpsc::UnboundedReceiver<SessionEvent>,
    }

    async fn next(events: &mut mpsc::UnboundedReceiver<SessionEvent>) -> SessionEvent {
        tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("timed out waiting for a Pi session event")
            .expect("Pi event channel closed unexpectedly")
    }

    fn policy() -> SessionPolicy {
        SessionPolicy::owc(
            PathBuf::from("/bin/true"),
            vec!["mcp".into()],
            ToolPolicy::AskUser,
            ToolPolicy::DenyAll,
        )
    }

    fn script(body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("pi");
        fs::write(&cli, body).unwrap();
        fs::set_permissions(&cli, Permissions::from_mode(0o755)).unwrap();
        (dir, cli)
    }

    async fn start() -> Pi {
        let (dir, cli) = script(MOCK);
        let (session, mut events) = crate::session::AgentSession::start_with_plan(
            crate::session::SessionConfig {
                data_dir: dir.path().to_path_buf(),
                agent_override: None,
                instructions: "OWC_INSTRUCTIONS".into(),
                policy: policy(),
            },
            crate::harness::LaunchPlan::Pi {
                cli,
                path_env: std::env::var_os("PATH").unwrap_or_default(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            next(&mut events).await,
            SessionEvent::Ready { .. }
        ));
        Pi {
            _dir: dir,
            session,
            events,
        }
    }

    #[tokio::test]
    async fn pi_gets_only_owc_tools_and_owc_decides_every_call() {
        let mut pi = start().await;
        pi.session.send_prompt("/mcp".into()).unwrap();
        let mut text = String::new();
        let mut asked = Vec::new();
        let mut calls = Vec::new();
        loop {
            match next(&mut pi.events).await {
                SessionEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    raw_input,
                } => {
                    asked.push((tool_name, raw_input.unwrap()));
                    pi.session.respond_permission(&request_id, true).unwrap();
                }
                SessionEvent::ToolCall { name, .. } => calls.push(name.unwrap()),
                SessionEvent::ToolCallUpdate {
                    status,
                    output_text,
                    ..
                } => {
                    assert_eq!(status, Some(ToolCallStatus::Completed));
                    calls.push(output_text.unwrap());
                }
                SessionEvent::TextDelta { text: delta } => text.push_str(&delta),
                SessionEvent::TurnDone { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(
            asked,
            [(
                "mcp__owc__crawl".to_owned(),
                json!({ "q": "mcp__owc_app__crawl" })
            )]
        );
        assert_eq!(calls, ["mcp__owc__sql", "one row"]);
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({
                "text": " /mcp",
                "decisions": [true, true, false, false, false, false],
                "flags": [],
                "tools": [
                    "mcp__owc_app__crawl",
                    "mcp__owc_app__sql",
                    "mcp__owc_app__status",
                    "mcp__owc_app__visualize",
                ],
                "servers": { "owc_app": { "command": "/bin/true", "args": ["mcp"] } },
                "instructions": "OWC_INSTRUCTIONS",
            })
        );
        pi.session.close().await;
        assert!(matches!(next(&mut pi.events).await, SessionEvent::Closed));
    }

    #[tokio::test]
    async fn pi_stops_while_an_approval_waits_and_reports_failed_turns() {
        let mut pi = start().await;
        for (prompt, expected) in [
            ("STOP", None),
            ("SIGNED_OUT", Some("/login")),
            ("FAIL", Some("model is overloaded")),
            ("STOP", None),
        ] {
            pi.session.send_prompt(prompt.into()).unwrap();
            loop {
                match (next(&mut pi.events).await, expected) {
                    (SessionEvent::PermissionRequest { .. }, None) => {
                        pi.session.cancel_turn().unwrap();
                    }
                    (SessionEvent::TurnDone { stop_reason }, None) => {
                        assert_eq!(stop_reason, StopReason::Cancelled);
                        break;
                    }
                    (SessionEvent::TurnError { message }, Some(expected)) => {
                        assert!(message.contains(expected), "{message}");
                        break;
                    }
                    (other, _) => panic!("unexpected {other:?} for {prompt}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn pi_that_never_starts_or_exits_early_says_so() {
        for (body, expected) in [
            ("#!/bin/sh\nexec sleep 10\n", "timed out"),
            (
                "#!/bin/sh\necho 'unknown option --mode' >&2\nexit 1\n",
                "unknown option --mode",
            ),
        ] {
            let (dir, cli) = script(body);
            let workspace = tempfile::tempdir_in(dir.path()).unwrap();
            let (events_tx, mut events) = mpsc::unbounded_channel();
            let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
            let (_shutdown_tx, shutdown_rx) = oneshot::channel();
            let driver = tokio::spawn(run_pi_driver(
                PiDriverConfig {
                    cli,
                    path_env: std::env::var_os("PATH").unwrap_or_default(),
                    workspace_dir: workspace.path().to_path_buf(),
                    instructions: String::new(),
                    policy: policy(),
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
            match next(&mut events).await {
                SessionEvent::TurnError { message } => {
                    assert!(message.contains(expected), "{message}");
                }
                other => panic!("unexpected {other:?}"),
            }
            assert!(matches!(next(&mut events).await, SessionEvent::Closed));
            driver.await.unwrap();
        }
    }
}
