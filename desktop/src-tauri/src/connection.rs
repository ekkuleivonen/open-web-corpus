use crate::ssh::Tunnel;
use owc_control::{Client, ClientError, StatusInfo, network_dir, validate_network_name};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::State;
use tokio::{net::UnixStream, sync::watch, time::timeout};

const CHANGED: &str = "The connection changed.";
const UNKNOWN: &str = "The connection closed. The outcome of the change is unknown. Check the peer before trying again.";
const MISMATCH: &str =
    "The network or peer id changed. Confirm the new connection before continuing.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub ssh: Option<String>,
    pub network: String,
    pub data: Option<String>,
}

#[cfg(test)]
impl Target {
    pub fn local(network: String) -> Self {
        Self {
            ssh: None,
            network,
            data: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub target: Target,
    pub(crate) network_id: Option<String>,
    pub(crate) peer_id: String,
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
        Ok(network_dir(&self.0.local_data, &self.target().network))
    }

    fn close(&self) {
        self.0.closed.send_replace(true);
        if let Ok(mut tunnel) = self.0.tunnel.try_lock() {
            tunnel.take();
        }
    }

    pub fn matches_ids(&self, network: Option<&str>, peer: &str) -> bool {
        self.0
            .saved
            .as_ref()
            .is_some_and(|saved| saved.network_id.as_deref() == network && saved.peer_id == peer)
    }

    async fn stopped(&self) -> Result<(), String> {
        let target = self.target();
        let entry = if target.ssh.is_some() {
            crate::reads::find(target).await?
        } else {
            owc_control::check_legacy_layout(&self.0.local_data)?;
            crate::reads::local_networks(&self.0.local_data)
                .await?
                .into_iter()
                .find(|n| n.name == target.network)
        };
        match (&self.0.saved, entry) {
            (Some(saved), Some(entry)) if entry.matches(saved) => {
                if matches!(entry.state, crate::reads::PeerState::Stopped) {
                    Ok(())
                } else {
                    Err("The peer is not confirmed stopped. Check its state again.".into())
                }
            }
            (None, None)
                if target.ssh.is_none()
                    && target.network == owc_control::MAIN_NETWORK
                    && !self
                        .local_folder()?
                        .try_exists()
                        .map_err(|e| e.to_string())? =>
            {
                Ok(())
            }
            _ => Err(MISMATCH.into()),
        }
    }

    async fn start(&self) -> Result<(), String> {
        self.stopped().await?;
        let target = self.target();
        if let Some(alias) = &target.ssh {
            let script = crate::reads::remote_owc(
                target.data.as_deref(),
                &[
                    "--network",
                    validate_network_name(&target.network)?,
                    "peer",
                    "start",
                ],
            )?;
            let status = crate::ssh::remote_command(alias)?
                .arg(script)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await
                .map_err(|e| format!("{UNKNOWN} ({e})"))?;
            match status.code() {
                Some(0) => (),
                Some(255) | None => return Err(UNKNOWN.into()),
                _ => {
                    return Err(format!(
                        "Could not start the peer on {alias} ({status}). Check the installation and data folder."
                    ));
                }
            }
        } else {
            crate::start_peer(&crate::bundled_owc()?, &self.0.local_data, &target.network).await?;
        }
        self.inspect(self.0.saved.is_some())
            .await?
            .ok_or("The peer did not answer after start.")?;
        Ok(())
    }

    pub fn generation(&self) -> u64 {
        self.0.generation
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
                *tunnel = Some(Tunnel::open(alias, &target.network, target.data.as_deref()).await?);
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
                        UnixStream::connect(path).await.map_err(ClientError::Io)?,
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
        if info.peer_id.is_empty() || (target.ssh.is_some() && info.network_id.is_none()) {
            return Err("The peer did not identify its network and peer.".into());
        }
        let found = Connection {
            target: target.clone(),
            network_id: info.network_id.clone(),
            peer_id: info.peer_id.clone(),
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
                    network: self.target().network.clone(),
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
        action: impl FnOnce(Client) -> F,
    ) -> Result<T, String> {
        let (client, _, _) = self
            .until_closed(
                async {
                    self.inspect(true)
                        .await?
                        .ok_or_else(|| "The peer is stopped.".into())
                },
                CHANGED,
            )
            .await?;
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
        let book: Book = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Book::default(),
            Err(e) => return Err(e.to_string()),
        };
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
        state.replace(selected, None, None, None, false)?;
        Ok(state)
    }

    pub fn shutdown(&self) {
        if let Some(old) = self.inner.lock().unwrap().active.take() {
            old.close();
        }
    }

    pub fn active(&self) -> Result<Session, String> {
        self.inner
            .lock()
            .unwrap()
            .active
            .clone()
            .ok_or_else(|| "Disconnected. Choose a connection.".into())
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

    fn select(&self, generation: u64, target: Option<Target>) -> Result<(), String> {
        self.replace(target, None, None, Some(generation), true)
    }

    fn replace(
        &self,
        target: Option<Target>,
        confirmed: Option<Connection>,
        previous: Option<&Connection>,
        expected: Option<u64>,
        persist: bool,
    ) -> Result<(), String> {
        if let Some(t) = &target {
            validate_network_name(&t.network)?;
            if t.ssh.is_none() && t.data.is_some() {
                return Err("Use the local data folder.".into());
            }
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
            if confirmed.is_some()
                && book
                    .saved
                    .iter()
                    .any(|c| Some(&c.target) == target.as_ref())
            {
                return Err("That connection already exists. Edit it instead.".into());
            }
        }
        if let Some(c) = confirmed {
            book.saved.retain(|old| old.target != c.target);
            book.saved.push(c);
        }
        book.selected = target
            .clone()
            .filter(|t| t.ssh.is_none() || book.saved.iter().any(|c| &c.target == t));
        if persist {
            let parent = self.path.parent().unwrap();
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
            serde_json::to_writer(&file, &book).map_err(|e| e.to_string())?;
            file.persist(&self.path).map_err(|e| e.to_string())?;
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

    pub fn check_update(&self, generation: u64, ssh: &str) -> Result<(), String> {
        let choices = self.snapshot();
        if generation != choices.generation || choices.selected.is_some() {
            return Err(CHANGED.into());
        }
        if choices
            .saved
            .iter()
            .any(|c| c.target.ssh.as_deref() == Some(ssh) && c.target.data.is_some())
        {
            return Err("This computer has a saved custom data folder. Check every data folder and update manually.".into());
        }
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

    async fn confirm(&self, generation: u64, connection: Connection) -> Result<(), String> {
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
}

impl Connections {
    async fn perform(&self, generation: u64, action: PeerAction) -> Result<Choices, String> {
        let session = self.session(generation)?;
        let _guard = session
            .0
            .changing
            .try_lock()
            .map_err(|_| "A peer action is already in progress.")?;
        let change = async {
            if !matches!(action, PeerAction::Start) {
                session.call(true, Client::stop).await?;
            }
            if matches!(action, PeerAction::Stop) {
                self.replace(None, None, None, Some(generation), true)?;
            } else {
                session.until_closed(session.start(), UNKNOWN).await?;
                self.replace(
                    Some(session.target().clone()),
                    None,
                    None,
                    Some(generation),
                    false,
                )?;
            }
            Ok(self.snapshot())
        };
        timeout(Duration::from_secs(90), change)
            .await
            .map_err(|_| UNKNOWN.to_string())?
    }
}

#[tauri::command]
pub async fn peer_action(
    state: State<'_, Connections>,
    generation: u64,
    action: PeerAction,
) -> Result<Choices, String> {
    state.perform(generation, action).await
}

#[tauri::command]
pub fn saved_connections(state: State<'_, Connections>) -> Choices {
    state.snapshot()
}

#[tauri::command]
pub fn select_connection(
    state: State<'_, Connections>,
    target: Option<Target>,
    generation: u64,
) -> Result<Choices, String> {
    state.select(generation, target)?;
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
pub async fn save_connection(
    state: State<'_, Connections>,
    generation: u64,
    connection: Connection,
    previous: Option<Connection>,
) -> Result<Choices, String> {
    let target = &connection.target;
    let found = crate::reads::find(target).await?.ok_or(MISMATCH)?;
    if !found.matches(&connection) {
        return Err(MISMATCH.into());
    }
    state.replace(
        Some(target.clone()),
        Some(connection),
        previous.as_ref(),
        Some(generation),
        true,
    )?;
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
