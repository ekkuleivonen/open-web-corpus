use std::collections::HashMap;
#[cfg(unix)]
use std::fs::Permissions;
use std::future::Future;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use owc_ai::{
    AgentSession, ContextItem, HarnessInfo, ModelChoice, ModelInfo, PromptSpec, PromptTurn,
    SessionConfig, SessionEvent, SessionPolicy, SqlFixRequest, TaskProfile, ToolPolicy,
    compose_instructions, detect_harnesses,
};
use owc_control::{ControlListener, ControlStream};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tempfile::TempDir;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::connection::{CHANGED, Connections, Session};

pub const AGENT_EVENT: &str = "agent-event";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEventEnvelope {
    pub session_id: String,
    pub tab_id: String,
    pub event: SessionEvent,
}

pub struct ControlProxy {
    _dir: TempDir,
    socket_path: PathBuf,
    shutdown_tx: Option<watch::Sender<bool>>,
    accept_task: JoinHandle<()>,
}

impl ControlProxy {
    pub fn start(session: Session, network_id: String) -> Result<Self, String> {
        let closed = session.closed_watcher();
        Self::start_with_connector(closed, move || {
            let session = session.clone();
            let network_id = network_id.clone();
            async move { session.connect_stream(Some(&network_id)).await }
        })
    }

    fn start_with_connector<F, Fut>(
        mut closed: watch::Receiver<bool>,
        connect: F,
    ) -> Result<Self, String>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ControlStream, String>> + Send + 'static,
    {
        if *closed.borrow() {
            return Err(CHANGED.into());
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("owc-agent-");
        #[cfg(unix)]
        builder.permissions(Permissions::from_mode(0o700));
        #[cfg(unix)]
        let dir = builder
            .tempdir_in("/tmp")
            .map_err(|error| format!("Could not create a private proxy folder: {error}"))?;
        #[cfg(not(unix))]
        let dir = builder
            .tempdir()
            .map_err(|error| format!("Could not create a private proxy folder: {error}"))?;
        let raw_path = dir.path().join("control.sock");
        let listener = ControlListener::bind_path(&raw_path)
            .map_err(|error| format!("Could not bind the agent control proxy: {error}"))?;
        let socket_path = listener.path().to_path_buf();

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let connect = Arc::new(connect);
        let accept_task = tokio::spawn(async move {
            let mut forwards = JoinSet::new();
            loop {
                if *closed.borrow() || *shutdown_rx.borrow() {
                    break;
                }
                let accepted = tokio::select! {
                    biased;
                    _ = closed.wait_for(|value| *value) => break,
                    _ = shutdown_rx.wait_for(|value| *value) => break,
                    Some(_) = forwards.join_next(), if !forwards.is_empty() => continue,
                    accepted = listener.accept() => accepted,
                };
                let Ok(mut client) = accepted else {
                    break;
                };
                let connect = Arc::clone(&connect);
                let mut conn_closed = closed.clone();
                let mut conn_shutdown = shutdown_rx.clone();
                forwards.spawn(async move {
                    let mut upstream = tokio::select! {
                        biased;
                        _ = conn_closed.wait_for(|value| *value) => return,
                        _ = conn_shutdown.wait_for(|value| *value) => return,
                        result = connect() => match result {
                            Ok(stream) => stream,
                            Err(_) => return,
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = conn_closed.wait_for(|value| *value) => {}
                        _ = conn_shutdown.wait_for(|value| *value) => {}
                        _ = owc_control::forward(&mut client, &mut upstream) => {}
                    }
                });
            }
            drop(listener);
            forwards.abort_all();
            while forwards.join_next().await.is_some() {}
        });

        Ok(Self {
            _dir: dir,
            socket_path,
            shutdown_tx: Some(shutdown_tx),
            accept_task,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        let _ = (&mut self.accept_task).await;
    }
}

impl Drop for ControlProxy {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        self.accept_task.abort();
    }
}

struct ActiveSession {
    session: AgentSession,
    proxy: ControlProxy,
}

impl ActiveSession {
    async fn close(self) {
        self.session.close().await;
        self.proxy.stop().await;
    }
}

#[derive(Default)]
struct AgentSessionsInner {
    next_id: u64,
    sessions: HashMap<String, ActiveSession>,
}

#[derive(Default)]
pub struct AgentSessions {
    inner: Arc<Mutex<AgentSessionsInner>>,
}

impl AgentSessions {
    pub(crate) async fn start_with_emitter<E>(
        &self,
        tab_id: String,
        proxy: ControlProxy,
        mut closed: watch::Receiver<bool>,
        config: SessionConfig,
        emit: E,
    ) -> Result<String, String>
    where
        E: Fn(AgentEventEnvelope) + Send + Sync + 'static,
    {
        if *closed.borrow() {
            proxy.stop().await;
            return Err(CHANGED.into());
        }
        let (session, mut events_rx) = match AgentSession::start(config).await {
            Ok(pair) => pair,
            Err(error) => {
                proxy.stop().await;
                return Err(error);
            }
        };
        let session_id = {
            let mut guard = self.inner.lock().unwrap();
            guard.next_id += 1;
            let id = format!("agent-{}", guard.next_id);
            guard
                .sessions
                .insert(id.clone(), ActiveSession { session, proxy });
            id
        };

        let inner = Arc::clone(&self.inner);
        let forward_id = session_id.clone();
        tokio::spawn(async move {
            let mut emitted_closed = false;
            let mut connection_changed = false;
            loop {
                tokio::select! {
                    biased;
                    result = closed.wait_for(|value| *value) => {
                        if result.is_ok() {
                            connection_changed = true;
                        }
                        break;
                    }
                    next = events_rx.recv() => {
                        match next {
                            Some(event) => {
                                if matches!(event, SessionEvent::Closed) {
                                    emitted_closed = true;
                                }
                                emit(AgentEventEnvelope {
                                    session_id: forward_id.clone(),
                                    tab_id: tab_id.clone(),
                                    event,
                                });
                                if emitted_closed {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
            let active = {
                let mut guard = inner.lock().unwrap();
                guard.sessions.remove(&forward_id)
            };
            if let Some(active) = active {
                active.close().await;
            }
            if connection_changed && !emitted_closed {
                emit(AgentEventEnvelope {
                    session_id: forward_id.clone(),
                    tab_id: tab_id.clone(),
                    event: SessionEvent::TurnError {
                        message: CHANGED.to_owned(),
                    },
                });
            }
            if !emitted_closed {
                emit(AgentEventEnvelope {
                    session_id: forward_id,
                    tab_id,
                    event: SessionEvent::Closed,
                });
            }
        });

        Ok(session_id)
    }

    pub fn prompt(&self, session_id: &str, turn: PromptTurn) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .sessions
            .get(session_id)
            .ok_or_else(|| "The agent session is closed.".to_owned())?;
        active.session.send_turn(turn)
    }

    pub fn respond_permission(
        &self,
        session_id: &str,
        request_id: &str,
        allow: bool,
    ) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .sessions
            .get(session_id)
            .ok_or_else(|| "The agent session is closed.".to_owned())?;
        active.session.respond_permission(request_id, allow)
    }

    pub fn cancel_turn(&self, session_id: &str) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .sessions
            .get(session_id)
            .ok_or_else(|| "The agent session is closed.".to_owned())?;
        active.session.cancel_turn()
    }

    pub async fn close_session(&self, session_id: &str) -> Result<(), String> {
        let active = {
            let mut guard = self.inner.lock().unwrap();
            guard.sessions.remove(session_id)
        };
        if let Some(active) = active {
            active.close().await;
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let drained: Vec<ActiveSession> = {
            let mut guard = self.inner.lock().unwrap();
            guard.sessions.drain().map(|(_, active)| active).collect()
        };
        drop(drained);
    }
}

#[tauri::command]
pub async fn agent_harnesses(
    state: State<'_, Connections>,
    refresh: Option<bool>,
) -> Result<Vec<HarnessInfo>, String> {
    let data_dir = state.local_data_dir();
    let do_refresh = refresh.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        if do_refresh {
            owc_ai::refresh_shell_path();
        }
        detect_harnesses(&data_dir, None)
    })
    .await
    .map_err(|error| format!("detecting AI harnesses: {error}"))
}

#[tauri::command]
pub async fn agent_start_session(
    app: AppHandle,
    connections: State<'_, Connections>,
    agents: State<'_, AgentSessions>,
    tab_id: String,
    generation: u64,
    network_id: String,
    harness_override: Option<String>,
) -> Result<String, String> {
    let session = connections.session(generation)?;
    session.verify_network(&network_id).await?;
    let views = session
        .call(false, Some(&network_id), |client| client.list_views())
        .await
        .ok();
    let proxy = ControlProxy::start(session.clone(), network_id)?;
    let policy = SessionPolicy::owc(
        crate::bundled_owc()?,
        vec![
            "mcp".to_owned(),
            "--socket".to_owned(),
            proxy.socket_path().display().to_string(),
        ],
        ToolPolicy::AskUser,
        ToolPolicy::AskUser,
    );
    let mut prompt_spec = PromptSpec::chat(&policy).with_crawl_watch(true);
    if let Some(ref views) = views {
        prompt_spec = prompt_spec.with_views(views);
    }
    let config = SessionConfig {
        data_dir: session.local_data_dir(),
        agent_override: harness_override,
        instructions: compose_instructions(&prompt_spec),
        policy,
    };
    agents
        .start_with_emitter(
            tab_id,
            proxy,
            session.closed_watcher(),
            config,
            move |envelope| {
                let _ = app.emit(AGENT_EVENT, envelope);
            },
        )
        .await
}

#[allow(clippy::too_many_arguments)]
async fn start_sql_only(
    app: AppHandle,
    connections: &Connections,
    agents: &AgentSessions,
    tab_id: String,
    generation: u64,
    network_id: String,
    harness_override: Option<String>,
    task: TaskProfile,
) -> Result<String, String> {
    let session = connections.session(generation)?;
    session.verify_network(&network_id).await?;
    let views = session
        .call(false, Some(&network_id), |client| client.list_views())
        .await
        .ok();
    let proxy = ControlProxy::start(session.clone(), network_id)?;
    let policy = SessionPolicy::sql_only(
        crate::bundled_owc()?,
        vec![
            "mcp".to_owned(),
            "--read-only".to_owned(),
            "--socket".to_owned(),
            proxy.socket_path().display().to_string(),
        ],
    );
    let mut prompt_spec = PromptSpec {
        task,
        ..PromptSpec::sql_fix(&policy)
    };
    if let Some(ref views) = views {
        prompt_spec = prompt_spec.with_views(views);
    }
    let config = SessionConfig {
        data_dir: session.local_data_dir(),
        agent_override: harness_override,
        instructions: compose_instructions(&prompt_spec),
        policy,
    };
    agents
        .start_with_emitter(
            tab_id,
            proxy,
            session.closed_watcher(),
            config,
            move |envelope| {
                let _ = app.emit(AGENT_EVENT, envelope);
            },
        )
        .await
}

#[tauri::command]
pub async fn agent_start_sql_fix(
    app: AppHandle,
    connections: State<'_, Connections>,
    agents: State<'_, AgentSessions>,
    tab_id: String,
    generation: u64,
    network_id: String,
    harness_override: Option<String>,
) -> Result<String, String> {
    start_sql_only(
        app,
        &connections,
        &agents,
        tab_id,
        generation,
        network_id,
        harness_override,
        TaskProfile::SqlFix,
    )
    .await
}

#[tauri::command]
pub async fn agent_start_view_proposal(
    app: AppHandle,
    connections: State<'_, Connections>,
    agents: State<'_, AgentSessions>,
    tab_id: String,
    generation: u64,
    network_id: String,
    harness_override: Option<String>,
) -> Result<String, String> {
    start_sql_only(
        app,
        &connections,
        &agents,
        tab_id,
        generation,
        network_id,
        harness_override,
        TaskProfile::ViewProposal,
    )
    .await
}

#[tauri::command]
pub fn agent_send_sql_fix(
    agents: State<'_, AgentSessions>,
    session_id: String,
    request: SqlFixRequest,
) -> Result<(), String> {
    agents.prompt(&session_id, request.into_turn()?)
}

#[tauri::command]
pub fn agent_prompt(
    agents: State<'_, AgentSessions>,
    session_id: String,
    prompt: String,
    contexts: Option<Vec<ContextItem>>,
    choice: Option<ModelChoice>,
) -> Result<(), String> {
    agents.prompt(
        &session_id,
        PromptTurn::new(prompt, contexts.unwrap_or_default())
            .with_choice(choice.unwrap_or_default()),
    )
}

#[tauri::command]
pub async fn agent_models(
    connections: State<'_, Connections>,
    harness: String,
) -> Result<Vec<ModelInfo>, String> {
    owc_ai::list_models(connections.local_data_dir(), Some(harness)).await
}

#[tauri::command]
pub fn agent_respond_permission(
    agents: State<'_, AgentSessions>,
    session_id: String,
    request_id: String,
    allow: bool,
) -> Result<(), String> {
    agents.respond_permission(&session_id, &request_id, allow)
}

#[tauri::command]
pub fn agent_cancel_turn(
    agents: State<'_, AgentSessions>,
    session_id: String,
) -> Result<(), String> {
    agents.cancel_turn(&session_id)
}

#[tauri::command]
pub async fn agent_close_session(
    agents: State<'_, AgentSessions>,
    session_id: String,
) -> Result<(), String> {
    agents.close_session(&session_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::time::Duration;

    use owc_ai::{StopReason, ToolCallStatus};
    use owc_control::{
        ControlListener, PROTOCOL_VERSION, Request, Response, StatusInfo, peer_dir, read_frame,
        write_frame,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    fn status_response(peer_id: &str, network_id: &str) -> Response {
        Response::status(StatusInfo {
            peer_id: peer_id.into(),
            protocol_version: PROTOCOL_VERSION,
            active_crawls: 0,
            pid: None,
            network_id: network_id.into(),
            fleet_id: "ef01".repeat(16),
            fleet_ids: Default::default(),
            removed: Vec::new(),
            board_peers: 0,
            contacts: None,
            chunks: Default::default(),
            fetch_memory: None,
            browser: None,
            software_version: None,
            name: None,
            contribution: Default::default(),
            sql: None,
            neighbours: Default::default(),
            solo: None,
            moving: None,
            damaged_files: vec![],
            connections: Default::default(),
            uptime: None,
            lock: None,
            can_rename: false,
            disk_full: false,
        })
    }

    fn write_mock_acp_script(path: &Path) {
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

req_id = 100

def ask_permission(tool_name, raw_input):
    global req_id
    req_id += 1
    rid = req_id
    send({
        "jsonrpc": "2.0",
        "id": rid,
        "method": "session/request_permission",
        "params": {
            "sessionId": "sess-desktop-1",
            "toolCall": {
                "toolCallId": f"tc-{rid}",
                "title": tool_name,
                "name": tool_name,
                "rawInput": raw_input,
            },
            "options": [
                {"optionId": "allow-once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "reject", "name": "Decline", "kind": "reject_once"},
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
            return "cancelled"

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
                "agentInfo": {"name": "mock-desktop-acp", "version": "0.1"},
                "agentCapabilities": {"sessionCapabilities": {}},
            },
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {"sessionId": "sess-desktop-1"},
        })
    elif method == "session/prompt":
        turn += 1
        sid = msg["params"]["sessionId"]
        prompt_text = msg["params"]["prompt"][0]["text"]
        if prompt_text == "WAIT_FOR_CANCEL":
            decision = ask_permission("mcp__owc__crawl", {"crawls": [{"pattern": "slow.example/*", "limit": 1}]})
            got_cancel = (decision == "cancelled")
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
                            "text": json.dumps({"turn": turn, "cancelled": got_cancel}),
                        },
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
            continue

        crawl_decision = ask_permission(
            "mcp__owc__crawl",
            {"crawls": [{"pattern": "example.org/*", "limit": 10}, {"pattern": "example.net/", "limit": 1}]},
        )
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": f"tc-sql-{turn}",
                    "title": "owc: sql",
                    "name": "mcp__owc__sql",
                    "kind": "other",
                    "status": "pending",
                    "rawInput": {"query": "SELECT 1"},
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
                    "toolCallId": f"tc-sql-{turn}",
                    "status": "completed",
                    "content": [{
                        "type": "content",
                        "content": {"type": "text", "text": "{\"total_rows\":1}"},
                    }],
                },
            },
        })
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
                            "prompt": prompt_text,
                        }),
                    },
                },
            },
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"####;
        let mut file = fs::File::create(path).unwrap();
        file.write_all(script.as_bytes()).unwrap();
    }

    async fn next_envelope(
        rx: &mut mpsc::UnboundedReceiver<AgentEventEnvelope>,
    ) -> AgentEventEnvelope {
        timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timed out waiting for agent event")
            .expect("agent event channel closed unexpectedly")
    }

    #[tokio::test]
    async fn control_proxy_forwards_traffic_and_stops_when_closed_fires() {
        let upstream_dir = tempfile::tempdir_in("/tmp").unwrap();
        let upstream_path = upstream_dir.path().join("upstream.sock");
        let upstream_listener = ControlListener::bind_path(&upstream_path).unwrap();
        let server_task = tokio::spawn(async move {
            while let Ok(mut stream) = upstream_listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    loop {
                        match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if &buf[..n] == b"drop" {
                                    break;
                                }
                                if &buf[..n] == b"hold" {
                                    let _ = stream.write_all(b"held").await;
                                    std::future::pending::<()>().await;
                                }
                                if stream.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });

        let (closed_tx, closed_rx) = watch::channel(false);
        let connect_path = upstream_path.clone();
        let proxy = ControlProxy::start_with_connector(closed_rx, move || {
            let path = connect_path.clone();
            async move {
                owc_control::connect_path(&path)
                    .await
                    .map_err(|error| error.to_string())
            }
        })
        .unwrap();

        #[cfg(unix)]
        {
            let dir_mode = std::fs::metadata(proxy.socket_path().parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let sock_mode = std::fs::metadata(proxy.socket_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(sock_mode, 0o600);
        }

        let mut client1 = owc_control::connect_path(proxy.socket_path())
            .await
            .unwrap();
        client1.write_all(b"hello-proxy").await.unwrap();
        let mut reply = [0u8; 11];
        client1.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"hello-proxy");

        let mut dropped = owc_control::connect_path(proxy.socket_path())
            .await
            .unwrap();
        dropped.write_all(b"drop").await.unwrap();
        let mut drop_buf = [0u8; 8];
        let drop_eof = timeout(Duration::from_secs(2), dropped.read(&mut drop_buf))
            .await
            .expect("client hung after upstream disconnected")
            .unwrap();
        assert_eq!(drop_eof, 0);

        let mut held = owc_control::connect_path(proxy.socket_path())
            .await
            .unwrap();
        held.write_all(b"hold").await.unwrap();
        let mut ack = [0u8; 4];
        held.read_exact(&mut ack).await.unwrap();
        assert_eq!(&ack, b"held");

        closed_tx.send_replace(true);

        let mut eof_buf = [0u8; 8];
        let closed_read = timeout(Duration::from_secs(2), held.read(&mut eof_buf))
            .await
            .expect("active forward was not aborted when closed fired")
            .unwrap();
        assert_eq!(closed_read, 0);

        let refused = timeout(Duration::from_secs(2), async {
            loop {
                match owc_control::connect_path(proxy.socket_path()).await {
                    Err(_) => break true,
                    Ok(mut stream) => {
                        let mut b = [0u8; 1];
                        if matches!(stream.read(&mut b).await, Ok(0) | Err(_)) {
                            break true;
                        }
                    }
                }
            }
        })
        .await
        .expect("proxy kept accepting connections after closed fired");
        assert!(refused);

        proxy.stop().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn control_proxy_via_session_enforces_peer_confirmation_and_network_id() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let data = dir.path().join("data");
        let book = dir.path().join("computers.json");
        let network_id = "abcd".repeat(16);
        let peer_id = "peer-1";
        fs::create_dir_all(peer_dir(&data)).unwrap();
        let listener = ControlListener::bind(&peer_dir(&data)).unwrap();

        let state = Connections::load(book, data).unwrap();
        state
            .select(
                state.snapshot().generation,
                Some(crate::connection::Target::local()),
            )
            .unwrap();
        let session = state.active().unwrap();
        let (seen, _) = tokio::join!(session.status(), async {
            let mut stream = listener.accept().await.unwrap();
            assert_eq!(
                read_frame::<_, Request>(&mut stream).await.unwrap(),
                Some(Request::check_target())
            );
            write_frame(&mut stream, &status_response(peer_id, &network_id))
                .await
                .unwrap();
        });
        let seen = seen.unwrap();
        let (confirmed, _) = tokio::join!(
            state.confirm(seen.generation, seen.confirm.unwrap()),
            async {
                let mut stream = listener.accept().await.unwrap();
                assert_eq!(
                    read_frame::<_, Request>(&mut stream).await.unwrap(),
                    Some(Request::check_target())
                );
                write_frame(&mut stream, &status_response(peer_id, &network_id))
                    .await
                    .unwrap();
            }
        );
        confirmed.unwrap();

        let session = state.active().unwrap();
        let proxy = ControlProxy::start(session.clone(), network_id.clone()).unwrap();

        let (status_reply, ()) = tokio::join!(
            async {
                let stream = owc_control::connect_path(proxy.socket_path())
                    .await
                    .unwrap();
                owc_control::Client::from_stream(stream).status().await
            },
            async {
                let mut check = listener.accept().await.unwrap();
                assert_eq!(
                    read_frame::<_, Request>(&mut check).await.unwrap(),
                    Some(Request::check_target())
                );
                write_frame(&mut check, &status_response(peer_id, &network_id))
                    .await
                    .unwrap();

                let mut proxied = listener.accept().await.unwrap();
                assert_eq!(
                    read_frame::<_, Request>(&mut proxied).await.unwrap(),
                    Some(Request::status())
                );
                write_frame(&mut proxied, &status_response(peer_id, &network_id))
                    .await
                    .unwrap();
            }
        );
        assert_eq!(status_reply.unwrap().peer_id, peer_id);

        let wrong_net_proxy = ControlProxy::start(session.clone(), "9999".repeat(16)).unwrap();
        let (wrong_net_reply, ()) = tokio::join!(
            async {
                let stream = owc_control::connect_path(wrong_net_proxy.socket_path())
                    .await
                    .unwrap();
                owc_control::Client::from_stream(stream).status().await
            },
            async {
                let mut check = listener.accept().await.unwrap();
                assert_eq!(
                    read_frame::<_, Request>(&mut check).await.unwrap(),
                    Some(Request::check_target())
                );
                write_frame(&mut check, &status_response(peer_id, &network_id))
                    .await
                    .unwrap();
            }
        );
        assert!(wrong_net_reply.is_err());

        proxy.stop().await;
        wrong_net_proxy.stop().await;
    }

    #[tokio::test]
    async fn agent_sessions_multi_turn_permissions_cancel_and_close() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let script_path = dir.path().join("mock_desktop_acp.py");
        write_mock_acp_script(&script_path);
        let agent_cmd = format!("python3 {}", script_path.display());

        let (closed_tx, closed_rx) = watch::channel(false);
        let proxy = ControlProxy::start_with_connector(closed_rx.clone(), || async {
            Err("unused".to_owned())
        })
        .unwrap();

        let agents = AgentSessions::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let session_id = agents
            .start_with_emitter(
                "tab-42".to_owned(),
                proxy,
                closed_rx,
                SessionConfig {
                    data_dir: dir.path().to_path_buf(),
                    agent_override: Some(agent_cmd),
                    instructions: "DESKTOP_RULES".to_owned(),
                    policy: SessionPolicy::owc(
                        PathBuf::from("/bin/true"),
                        vec!["mcp".to_owned()],
                        ToolPolicy::AskUser,
                        ToolPolicy::AskUser,
                    ),
                },
                move |envelope| {
                    let _ = tx.send(envelope);
                },
            )
            .await
            .unwrap();
        assert_eq!(session_id, "agent-1");

        let ready = next_envelope(&mut rx).await;
        let ready_json = serde_json::to_value(&ready).unwrap();
        assert_eq!(ready_json["sessionId"], "agent-1");
        assert_eq!(ready_json["tabId"], "tab-42");
        assert_eq!(ready_json["event"]["type"], "ready");
        assert_eq!(ready_json["event"]["displayName"], "python3");

        assert!(agents.prompt(&session_id, PromptTurn::text("   ")).is_err());
        agents
            .prompt(&session_id, PromptTurn::text("first question"))
            .unwrap();

        let mut turn1_text = String::new();
        let mut saw_perm_json = None;
        let mut saw_tool_completed = false;
        loop {
            let env = next_envelope(&mut rx).await;
            assert_eq!(env.session_id, "agent-1");
            assert_eq!(env.tab_id, "tab-42");
            match &env.event {
                SessionEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    ..
                } => {
                    saw_perm_json = Some(serde_json::to_value(&env).unwrap());
                    assert_eq!(tool_name, "mcp__owc__crawl");
                    agents
                        .respond_permission(&session_id, request_id, true)
                        .unwrap();
                }
                SessionEvent::ToolCallUpdate {
                    status: Some(ToolCallStatus::Completed),
                    output_text,
                    ..
                } => {
                    assert_eq!(output_text.as_deref(), Some("{\"total_rows\":1}"));
                    saw_tool_completed = true;
                }
                SessionEvent::TextDelta { text } => turn1_text.push_str(text),
                SessionEvent::TurnDone { stop_reason } => {
                    assert_eq!(*stop_reason, StopReason::EndTurn);
                    let done_json = serde_json::to_value(&env).unwrap();
                    assert_eq!(done_json["event"]["type"], "turnDone");
                    break;
                }
                SessionEvent::TurnError { message } => panic!("unexpected turn error: {message}"),
                _ => {}
            }
        }
        let perm_json = saw_perm_json.expect("expected permissionRequest event");
        assert_eq!(perm_json["event"]["type"], "permissionRequest");
        assert_eq!(perm_json["event"]["toolName"], "mcp__owc__crawl");
        assert_eq!(
            perm_json["event"]["rawInput"]["crawls"][1]["pattern"],
            "example.net/"
        );
        assert!(saw_tool_completed);
        let turn1_report: serde_json::Value = serde_json::from_str(&turn1_text).unwrap();
        assert_eq!(turn1_report["turn"], 1);
        assert_eq!(turn1_report["crawl"], "allow-once");

        agents
            .prompt(&session_id, PromptTurn::text("second question"))
            .unwrap();
        let mut turn2_text = String::new();
        loop {
            let env = next_envelope(&mut rx).await;
            match env.event {
                SessionEvent::PermissionRequest { request_id, .. } => {
                    agents
                        .respond_permission(&session_id, &request_id, false)
                        .unwrap();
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
        let turn2_report: serde_json::Value = serde_json::from_str(&turn2_text).unwrap();
        assert_eq!(turn2_report["turn"], 2);
        assert_eq!(turn2_report["crawl"], "reject");

        agents
            .prompt(&session_id, PromptTurn::text("WAIT_FOR_CANCEL"))
            .unwrap();
        let mut cancel_text = String::new();
        loop {
            let env = next_envelope(&mut rx).await;
            match env.event {
                SessionEvent::PermissionRequest { .. } => {
                    agents.cancel_turn(&session_id).unwrap();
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

        agents.close_session(&session_id).await.unwrap();
        let closed_env = next_envelope(&mut rx).await;
        assert!(matches!(closed_env.event, SessionEvent::Closed));
        assert!(
            agents
                .prompt(&session_id, PromptTurn::text("after close"))
                .is_err()
        );

        drop(closed_tx);
    }

    #[tokio::test]
    async fn sql_fix_refuses_changes_without_asking_and_closes_mid_turn() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let script_path = dir.path().join("mock_sql_fix_acp.py");
        write_mock_acp_script(&script_path);
        let (_closed_tx, closed_rx) = watch::channel(false);
        let proxy = ControlProxy::start_with_connector(closed_rx.clone(), || async {
            Err("unused".to_owned())
        })
        .unwrap();
        let socket_path = proxy.socket_path().to_path_buf();
        let policy = SessionPolicy::sql_only(PathBuf::from("/bin/true"), vec!["mcp".to_owned()]);
        assert_eq!(policy.evaluate_tool("mcp__owc__sql"), ToolPolicy::AllowAll);
        for tool in [
            "mcp__owc__crawl",
            "mcp__owc__save_view",
            "mcp__owc__delete_view",
            "Bash",
            "Write",
        ] {
            assert_eq!(policy.evaluate_tool(tool), ToolPolicy::DenyAll, "{tool}");
        }

        let agents = AgentSessions::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let session_id = agents
            .start_with_emitter(
                "sql-fix-1".to_owned(),
                proxy,
                closed_rx,
                SessionConfig {
                    data_dir: dir.path().to_path_buf(),
                    agent_override: Some(format!("python3 {}", script_path.display())),
                    instructions: "SQL_FIX_RULES".to_owned(),
                    policy,
                },
                move |envelope| {
                    let _ = tx.send(envelope);
                },
            )
            .await
            .unwrap();

        agents
            .prompt(&session_id, PromptTurn::text("fix this"))
            .unwrap();
        let mut reply = String::new();
        loop {
            match next_envelope(&mut rx).await.event {
                SessionEvent::PermissionRequest { tool_name, .. } => {
                    panic!("a SQL fix asked to use {tool_name}")
                }
                SessionEvent::TextDelta { text } => reply.push_str(&text),
                SessionEvent::TurnDone { .. } => break,
                SessionEvent::TurnError { message } => panic!("unexpected turn error: {message}"),
                _ => {}
            }
        }
        let report: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(report["crawl"], "reject");

        agents
            .prompt(&session_id, PromptTurn::text("WAIT_FOR_CANCEL"))
            .unwrap();
        agents.close_session(&session_id).await.unwrap();
        loop {
            if matches!(next_envelope(&mut rx).await.event, SessionEvent::Closed) {
                break;
            }
        }
        assert!(!socket_path.exists());
        assert!(agents.inner.lock().unwrap().sessions.is_empty());
    }

    #[tokio::test]
    async fn agent_session_closes_and_reports_when_connection_changes() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let script_path = dir.path().join("mock_disconnect_acp.py");
        write_mock_acp_script(&script_path);
        let agent_cmd = format!("python3 {}", script_path.display());

        let (closed_tx, closed_rx) = watch::channel(false);
        let proxy = ControlProxy::start_with_connector(closed_rx.clone(), || async {
            Err("unused".to_owned())
        })
        .unwrap();

        let agents = AgentSessions::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let session_id = agents
            .start_with_emitter(
                "tab-9".to_owned(),
                proxy,
                closed_rx,
                SessionConfig {
                    data_dir: dir.path().to_path_buf(),
                    agent_override: Some(agent_cmd),
                    instructions: "DESKTOP_RULES".to_owned(),
                    policy: SessionPolicy::owc(
                        PathBuf::from("/bin/true"),
                        vec!["mcp".to_owned()],
                        ToolPolicy::AskUser,
                        ToolPolicy::AskUser,
                    ),
                },
                move |envelope| {
                    let _ = tx.send(envelope);
                },
            )
            .await
            .unwrap();

        assert!(matches!(
            next_envelope(&mut rx).await.event,
            SessionEvent::Ready { .. }
        ));

        closed_tx.send_replace(true);

        let err_env = next_envelope(&mut rx).await;
        match err_env.event {
            SessionEvent::TurnError { message } => assert_eq!(message, CHANGED),
            other => panic!("expected TurnError, got {other:?}"),
        }
        let closed_env = next_envelope(&mut rx).await;
        assert!(matches!(closed_env.event, SessionEvent::Closed));
        assert!(rx.try_recv().is_err());
        assert!(
            agents
                .prompt(&session_id, PromptTurn::text("after disconnect"))
                .is_err()
        );
    }
}
