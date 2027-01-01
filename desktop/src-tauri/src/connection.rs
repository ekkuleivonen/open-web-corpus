pub mod fleet;
pub mod local;

use crate::ssh::Tunnel;
use owc_control::{Client, ClientError, StatusInfo, peer_dir};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, State};
use tokio::{sync::watch, time::timeout};

pub(crate) const CHANGED: &str = "The connection changed.";
const UNKNOWN: &str = "The connection closed. The outcome of the change is unknown. Check the peer before trying again.";
const STOPPED: &str = "The connected peer is stopped. Start it, then try again.";
const MISMATCH: &str = "The peer id changed. Confirm the new connection before continuing.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub ssh: Option<String>,
    pub data: Option<String>,
}

impl Target {
    pub fn local() -> Self {
        Self {
            ssh: None,
            data: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub target: Target,
    pub(crate) peer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending: Option<Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pending {
    Move,
    Remove,
}

struct Selection {
    target: Target,
    saved: Option<Connection>,
    local_data: PathBuf,
    tunnel: tokio::sync::Mutex<Option<Tunnel>>,
    closed: watch::Sender<bool>,
    changing: tokio::sync::Mutex<()>,
    generation: u64,
}

#[derive(Clone)]
pub struct Session(Arc<Selection>);

impl Session {
    pub fn target(&self) -> &Target {
        &self.0.target
    }

    pub fn local_folder(&self) -> Result<PathBuf, String> {
        if self.target().ssh.is_some() {
            return Err("This action needs a local connection.".into());
        }
        Ok(peer_dir(&self.0.local_data))
    }

    fn close(&self) {
        self.0.closed.send_replace(true);
        if let Ok(mut tunnel) = self.0.tunnel.try_lock() {
            tunnel.take();
        }
    }

    async fn stopped(&self) -> Result<(), String> {
        let target = self.target();
        let entry = if target.ssh.is_some() {
            crate::reads::find(target).await?
        } else {
            crate::reads::local_peer(&self.0.local_data).await?
        };
        match (&self.0.saved, entry) {
            (Some(saved), Some(entry)) if entry.peer_id == saved.peer_id => {
                if matches!(entry.state, crate::reads::PeerState::Stopped) {
                    Ok(())
                } else {
                    Err("The peer is not confirmed stopped. Check its state again.".into())
                }
            }
            _ => Err(MISMATCH.into()),
        }
    }

    async fn stop_older(&self) -> Result<(), String> {
        self.local_folder()?;
        let data = &self.0.local_data;
        match (&self.0.saved, crate::reads::local_peer(data).await?) {
            (Some(saved), Some(entry)) if entry.peer_id == saved.peer_id => {
                if !matches!(entry.state, crate::reads::PeerState::Stopped) {
                    crate::run_owc(&crate::bundled_owc()?, data, &["peer", "stop"]).await?;
                }
                Ok(())
            }
            _ => Err(MISMATCH.into()),
        }
    }

    async fn start(&self) -> Result<Option<String>, String> {
        self.stopped().await?;
        let target = self.target();
        let notice = if let Some(alias) = &target.ssh {
            let script = crate::reads::remote_owc(target.data.as_deref(), &["peer", "start"])?;
            let output = crate::ssh::remote_command(alias)?
                .arg(script)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .output()
                .await
                .map_err(|e| format!("{UNKNOWN} ({e})"))?;
            match output.status.code() {
                Some(0) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    owc_control::service::extract_service_notice(&stderr)
                        .map(|notice| format!("On {alias}: {notice}"))
                }
                Some(255) | None => return Err(UNKNOWN.into()),
                _ => {
                    return Err(format!(
                        "Could not start the peer on {alias} ({}). Check the installation and data folder.",
                        output.status
                    ));
                }
            }
        } else {
            let (_, notice) =
                crate::start_peer_with_notice(&crate::bundled_owc()?, &self.0.local_data).await?;
            notice
        };
        self.inspect(true)
            .await?
            .ok_or("The peer did not answer after start.")?;
        Ok(notice)
    }

    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    pub fn closed_watcher(&self) -> watch::Receiver<bool> {
        self.0.closed.subscribe()
    }

    pub fn local_data_dir(&self) -> PathBuf {
        self.0.local_data.clone()
    }

    pub async fn verify_network(&self, network: &str) -> Result<(), String> {
        self.until_closed(
            async {
                let (_, info, _) = self
                    .inspect(true)
                    .await?
                    .ok_or_else(|| STOPPED.to_owned())?;
                if info.network_id != network {
                    return Err(CHANGED.into());
                }
                Ok(())
            },
            CHANGED,
        )
        .await
    }

    pub async fn connect_stream(
        &self,
        network: Option<&str>,
    ) -> Result<owc_control::ControlStream, String> {
        self.until_closed(
            async {
                let (_, info, _) = self
                    .inspect(true)
                    .await?
                    .ok_or_else(|| STOPPED.to_owned())?;
                if network.is_some_and(|id| id != info.network_id) {
                    return Err(CHANGED.into());
                }
                let socket = if self.target().ssh.is_some() {
                    let tunnel = self.0.tunnel.lock().await;
                    let path = tunnel
                        .as_ref()
                        .map(Tunnel::socket)
                        .ok_or_else(|| CHANGED.to_owned())?;
                    Some(path)
                } else {
                    None
                };
                let wait = Duration::from_secs(if socket.is_some() { 10 } else { 2 });
                timeout(wait, async {
                    match &socket {
                        Some(path) => owc_control::connect_path(path).await,
                        None => {
                            let folder = self.local_folder().map_err(std::io::Error::other)?;
                            owc_control::transport::connect(&folder).await
                        }
                    }
                })
                .await
                .map_err(|_| "The peer did not answer. Reconnect and try again.".to_owned())?
                .map_err(|error| {
                    if socket.is_some() {
                        format!(
                            "Could not reach the peer through SSH: {error}. Check socket forwarding and reconnect."
                        )
                    } else if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) {
                        STOPPED.to_owned()
                    } else {
                        error.to_string()
                    }
                })
            },
            CHANGED,
        )
        .await
    }

    pub async fn until_closed<T>(
        &self,
        future: impl Future<Output = Result<T, String>>,
        lost: &str,
    ) -> Result<T, String> {
        let mut closed = self.0.closed.subscribe();
        tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => Err(lost.into()),
            result = future => {
                if *self.0.closed.borrow() { Err(lost.into()) } else { result }
            }
        }
    }

    async fn inspect(
        &self,
        check: bool,
    ) -> Result<Option<(Client, StatusInfo, Connection)>, String> {
        let target = self.target();
        let socket = if let Some(alias) = &target.ssh {
            let mut tunnel = self.0.tunnel.lock().await;
            if tunnel.as_mut().is_none_or(|t| !t.running()) {
                *tunnel = Some(Tunnel::open(alias, target.data.as_deref()).await?);
            }
            Some(tunnel.as_ref().unwrap().socket())
        } else {
            None
        };
        let result = timeout(
            Duration::from_secs(if socket.is_some() { 10 } else { 2 }),
            async {
                let mut client = match &socket {
                    Some(path) => Client::from_stream(
                        owc_control::connect_path(path)
                            .await
                            .map_err(ClientError::Io)?,
                    ),
                    None => {
                        Client::connect(&self.local_folder().map_err(ClientError::Protocol)?)
                            .await?
                    }
                };
                let info = client.check_target().await?;
                Ok::<_, ClientError>((client, info))
            },
        )
        .await
        .map_err(|_| "The peer did not answer. Reconnect and try again.")?;
        let (client, info) = match result {
            Ok(pair) => pair,
            Err(ClientError::NotRunning(_)) => return Ok(None),
            Err(e) if socket.is_some() => {
                return Err(format!(
                    "Could not reach the peer through SSH: {e}. Check socket forwarding and reconnect."
                ));
            }
            Err(e) => return Err(e.to_string()),
        };
        if info.peer_id.is_empty() {
            return Err("The peer did not provide its id.".into());
        }
        let found = Connection {
            target: target.clone(),
            peer_id: info.peer_id.clone(),
            pending: None,
            name: None,
        };
        if check && self.0.saved.as_ref() != Some(&found) {
            return Err(MISMATCH.into());
        }
        Ok(Some((client, info, found)))
    }

    pub async fn status(&self) -> Result<crate::NetworkStatus, String> {
        self.until_closed(
            async {
                let mut status = crate::NetworkStatus {
                    generation: self.generation(),
                    ssh: self.target().ssh.clone(),
                    network: String::new(),
                    peer: None,
                    confirm: None,
                };
                let inspected = match self.inspect(false).await {
                    Err(error)
                        if self.target().ssh.is_some()
                            && !error.contains("control protocol mismatch") =>
                    {
                        match self.stopped().await {
                            Ok(()) => None,
                            Err(e) if e == MISMATCH => return Err(e),
                            Err(_) => return Err(error),
                        }
                    }
                    Ok(None) => {
                        self.stopped().await?;
                        None
                    }
                    other => other?,
                };
                if let Some((_, info, found)) = inspected {
                    if self.0.saved.as_ref() == Some(&found) {
                        status.network = if info.is_solo() {
                            "Solo mode".to_owned()
                        } else {
                            info.name
                                .clone()
                                .unwrap_or_else(|| info.network_id.chars().take(12).collect())
                        };
                        status.peer = Some(info.into());
                    } else {
                        status.confirm = Some(found);
                    }
                }
                Ok(status)
            },
            CHANGED,
        )
        .await
    }

    pub async fn call<T, F: Future<Output = Result<T, ClientError>>>(
        &self,
        change: bool,
        network: Option<&str>,
        action: impl FnOnce(Client) -> F,
    ) -> Result<T, String> {
        let (client, info, _) = self
            .until_closed(
                async { self.inspect(true).await?.ok_or_else(|| STOPPED.into()) },
                CHANGED,
            )
            .await?;
        if network.is_some_and(|id| id != info.network_id) {
            return Err(CHANGED.into());
        }
        self.until_closed(
            async {
                action(client).await.map_err(|e| match e {
                    ClientError::Remote(_) => e.to_string(),
                    _ if change => format!("{UNKNOWN} ({e})"),
                    _ => e.to_string(),
                })
            },
            if change { UNKNOWN } else { CHANGED },
        )
        .await
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Book {
    saved: Vec<Connection>,
    selected: Option<Target>,
}
struct Inner {
    book: Book,
    active: Option<Session>,
    generation: u64,
}
pub struct Connections {
    path: PathBuf,
    local_data: PathBuf,
    inner: Mutex<Inner>,
}

impl Connections {
    pub fn load(path: PathBuf, local_data: PathBuf) -> Result<Self, String> {
        let mut book: Book = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Book::default(),
            Err(e) => return Err(e.to_string()),
        };
        let is_legacy_managed = |t: &Target| t.ssh.is_none() && t.data.is_some();
        let dropped = book.saved.iter().any(|c| is_legacy_managed(&c.target))
            || book.selected.as_ref().is_some_and(is_legacy_managed);
        if dropped {
            book.saved.retain(|c| !is_legacy_managed(&c.target));
            if book.selected.as_ref().is_some_and(is_legacy_managed) {
                book.selected = book
                    .saved
                    .iter()
                    .find(|c| c.target == Target::local())
                    .map(|c| c.target.clone());
            }
        }
        let remote = book.selected.as_ref().is_some_and(|t| t.ssh.is_some());
        if remote {
            book.selected = book
                .saved
                .iter()
                .find(|c| c.target == Target::local())
                .map(|c| c.target.clone());
        }
        let selected = book.selected.clone();
        let state = Self {
            path,
            local_data,
            inner: Mutex::new(Inner {
                book,
                active: None,
                generation: 0,
            }),
        };
        state.replace(selected, None, None, None, dropped || remote)?;
        Ok(state)
    }

    pub fn shutdown(&self) {
        if let Some(old) = self.inner.lock().unwrap().active.take() {
            old.close();
        }
    }

    pub fn local_data_dir(&self) -> PathBuf {
        self.local_data.clone()
    }

    pub fn active(&self) -> Result<Session, String> {
        self.inner
            .lock()
            .unwrap()
            .active
            .clone()
            .ok_or_else(|| "Choose a computer first.".into())
    }

    pub fn session(&self, generation: u64) -> Result<Session, String> {
        self.active().and_then(|s| {
            if s.generation() == generation {
                Ok(s)
            } else {
                Err(CHANGED.into())
            }
        })
    }

    pub(crate) fn select(&self, generation: u64, target: Option<Target>) -> Result<(), String> {
        self.replace(target, None, None, Some(generation), true)
    }

    pub(crate) fn replace_clearing_pending(
        &self,
        target: Option<Target>,
        confirmed: Option<Connection>,
        expected: Option<u64>,
    ) -> Result<(), String> {
        self.replace_inner(target, confirmed, None, expected, true, true)
    }

    fn replace(
        &self,
        target: Option<Target>,
        confirmed: Option<Connection>,
        previous: Option<&Connection>,
        expected: Option<u64>,
        persist: bool,
    ) -> Result<(), String> {
        self.replace_inner(target, confirmed, previous, expected, persist, false)
    }

    fn replace_inner(
        &self,
        target: Option<Target>,
        confirmed: Option<Connection>,
        previous: Option<&Connection>,
        expected: Option<u64>,
        persist: bool,
        clear_pending: bool,
    ) -> Result<(), String> {
        if let Some(t) = &target
            && t.ssh.is_none()
            && t.data.is_some()
        {
            return Err("Use the local data folder.".into());
        }
        let mut inner = self.inner.lock().unwrap();
        if expected.is_some_and(|id| id != inner.generation) {
            return Err(CHANGED.into());
        }
        let mut book = Book {
            saved: inner.book.saved.clone(),
            selected: None,
        };
        if let Some(old) = previous {
            let index = book.saved.iter().position(|c| c == old).ok_or(CHANGED)?;
            book.saved.remove(index);
        }
        if let Some(c) = confirmed {
            book.saved.retain(|old| old.target != c.target);
            book.saved.push(c);
        }
        if clear_pending {
            for entry in &mut book.saved {
                if entry.target.ssh.is_some() {
                    entry.pending = None;
                }
            }
        }
        book.selected = target
            .clone()
            .filter(|t| t.ssh.is_none() || book.saved.iter().any(|c| &c.target == t));
        if persist {
            self.write(&book)?;
        }
        if let Some(old) = inner.active.take() {
            old.close();
        }
        inner.generation += 1;
        inner.active = target.map(|target| {
            Session(Arc::new(Selection {
                saved: book.saved.iter().find(|c| c.target == target).cloned(),
                target,
                local_data: self.local_data.clone(),
                tunnel: tokio::sync::Mutex::new(None),
                closed: watch::channel(false).0,
                changing: tokio::sync::Mutex::new(()),
                generation: inner.generation,
            }))
        });
        inner.book = book;
        Ok(())
    }

    pub(crate) fn check_generation(&self, generation: u64) -> Result<(), String> {
        if self.snapshot().generation == generation {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    }

    pub(crate) fn change_saved(
        &self,
        generation: u64,
        change: impl FnOnce(&mut Vec<Connection>),
    ) -> Result<Choices, String> {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.generation != generation {
                return Err(CHANGED.into());
            }
            let mut saved = inner.book.saved.clone();
            change(&mut saved);
            let book = Book {
                saved,
                selected: inner.book.selected.clone(),
            };
            self.write(&book)?;
            inner.book = book;
        }
        Ok(self.snapshot())
    }

    pub(crate) fn record(
        &self,
        generation: u64,
        here: String,
        added: Option<Connection>,
    ) -> Result<Choices, String> {
        self.change_saved(generation, |saved| {
            if let Some(added) = added {
                saved.retain(|c| c.target != added.target && c.peer_id != added.peer_id);
                saved.push(added);
            }
        })?;
        let local = Connection {
            target: Target::local(),
            peer_id: here,
            pending: None,
            name: None,
        };
        if !self.snapshot().saved.contains(&local) {
            self.replace(
                Some(Target::local()),
                Some(local),
                None,
                Some(generation),
                true,
            )?;
        }
        Ok(self.snapshot())
    }

    pub(crate) fn forget_local(&self, generation: u64) -> Result<Choices, String> {
        let saved = self.snapshot().saved;
        let local = saved.iter().find(|c| c.target == Target::local());
        self.replace(None, None, local, Some(generation), true)?;
        self.change_saved(self.snapshot().generation, Vec::clear)
    }

    fn write(&self, book: &Book) -> Result<(), String> {
        let parent = self.path.parent().unwrap();
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        serde_json::to_writer(&file, book).map_err(|e| e.to_string())?;
        file.persist(&self.path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Choices {
        let inner = self.inner.lock().unwrap();
        Choices {
            generation: inner.generation,
            selected: inner.active.as_ref().map(|s| s.target().clone()),
            saved: inner.book.saved.clone(),
        }
    }

    fn forget(&self, generation: u64, old: &Connection) -> Result<(), String> {
        let selected = self.snapshot().selected.filter(|t| t != &old.target);
        self.replace(selected, None, Some(old), Some(generation), true)
    }

    pub(crate) async fn confirm(
        &self,
        generation: u64,
        connection: Connection,
    ) -> Result<(), String> {
        let session = self.session(generation)?;
        if session.status().await?.confirm.as_ref() != Some(&connection) {
            return Err(MISMATCH.into());
        }
        self.replace(
            Some(connection.target.clone()),
            Some(connection),
            None,
            Some(generation),
            true,
        )
    }
}

#[derive(Serialize)]
pub struct Choices {
    pub generation: u64,
    pub selected: Option<Target>,
    pub saved: Vec<Connection>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerAction {
    Start,
    Stop,
    Restart,
    Update,
}

impl Connections {
    #[cfg(test)]
    async fn perform(&self, generation: u64, action: PeerAction) -> Result<Choices, String> {
        let (choices, _) = self.perform_with_notice(generation, action).await?;
        Ok(choices)
    }

    async fn perform_with_notice(
        &self,
        generation: u64,
        action: PeerAction,
    ) -> Result<(Choices, Option<String>), String> {
        let session = self.session(generation)?;
        let _guard = session
            .0
            .changing
            .try_lock()
            .map_err(|_| "A peer action is already in progress.")?;
        let change = async {
            match action {
                PeerAction::Start => (),
                PeerAction::Update => session.until_closed(session.stop_older(), UNKNOWN).await?,
                PeerAction::Stop | PeerAction::Restart => {
                    session.call(true, None, Client::stop).await?;
                    if session.target().ssh.is_none() {
                        let data = session.local_data_dir();
                        if matches!(action, PeerAction::Stop) {
                            owc_control::service::disable_and_stop(&data)?;
                        } else {
                            owc_control::service::stop_for_update(&data)?;
                        }
                    }
                }
            }
            let notice = if !matches!(action, PeerAction::Stop) {
                session.until_closed(session.start(), UNKNOWN).await?
            } else {
                None
            };
            let target = Some(session.target().clone());
            self.replace(target, None, None, Some(generation), false)?;
            Ok((self.snapshot(), notice))
        };
        let limit = if matches!(action, PeerAction::Update) {
            180
        } else {
            90
        };
        timeout(Duration::from_secs(limit), change)
            .await
            .map_err(|_| UNKNOWN.to_string())?
    }
}

#[tauri::command]
pub async fn peer_action(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    action: PeerAction,
) -> Result<Choices, String> {
    let (choices, notice) = state.perform_with_notice(generation, action).await?;
    crate::show_service_notice(Some(&app), notice);
    Ok(choices)
}

#[tauri::command]
pub fn saved_connections(state: State<'_, Connections>) -> Choices {
    state.snapshot()
}

#[tauri::command]
pub fn select_connection(
    state: State<'_, Connections>,
    target: Target,
    generation: u64,
) -> Result<Choices, String> {
    state.select(generation, Some(target))?;
    Ok(state.snapshot())
}

#[tauri::command]
pub fn forget_connection(
    state: State<'_, Connections>,
    generation: u64,
    connection: Connection,
) -> Result<Choices, String> {
    state.forget(generation, &connection)?;
    Ok(state.snapshot())
}

#[tauri::command]
pub async fn confirm_connection(
    state: State<'_, Connections>,
    generation: u64,
    connection: Connection,
) -> Result<Choices, String> {
    state.confirm(generation, connection).await?;
    Ok(state.snapshot())
}

#[cfg(test)]
mod tests;
