use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use owc_control::{Client, MAX_INVITATION, check_network_name};
use serde::Deserialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::oneshot,
    time::timeout,
};

use super::{CHANGED, Choices, Connection, Connections, Session, Target};
use crate::{
    bundled_owc,
    clipboard::{ClearOutcome, ClipboardStatus, PrivateClipboard},
    reads::{self, PeerState},
};
use zeroize::Zeroizing;

const LOST: &str = "Setup interrupted. Check this computer’s peer before trying again.";
const REPLACE_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Create(String),
    Paste(String),
    File(PathBuf),
}

#[derive(Deserialize)]
pub struct Input {
    source: Source,
    recovery: Option<PathBuf>,
}

pub use owc_control::fleet::Amounts as Limits;

#[derive(Deserialize)]
pub struct Confirmation {
    fingerprint: String,
    limits: Limits,
    replace: bool,
}

#[tauri::command]
pub async fn choose_setup_file(app: AppHandle, recovery: bool) -> Result<Option<PathBuf>, String> {
    let (chosen, choice) = oneshot::channel();
    app.dialog()
        .file()
        .set_title(if recovery {
            "Open fleet secret"
        } else {
            "Open invitation"
        })
        .pick_file(move |path| {
            let _ = chosen.send(path);
        });
    choice
        .await
        .map_err(|_| "The file dialog closed.")?
        .map(|file| file.into_path().map_err(|_| "Choose a local file.".into()))
        .transpose()
}

async fn invitation(path: &Path) -> Result<Vec<u8>, String> {
    let invalid = "Choose a regular file containing one invitation.";
    let meta = tokio::fs::metadata(path).await.map_err(|_| invalid)?;
    if !meta.is_file() || meta.len() > MAX_INVITATION as u64 + 2 {
        return Err(invalid.into());
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| invalid)?
        .take(MAX_INVITATION as u64 + 3)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| invalid)?;
    Ok(bytes)
}

impl Connections {
    fn check_setup_generation(&self, generation: u64) -> Result<(), String> {
        let choices = self.snapshot();
        if choices.generation != generation
            || choices.selected.is_some_and(|t| t != Target::local())
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    async fn setup(
        &self,
        generation: u64,
        input: Input,
        confirmation: Option<Confirmation>,
    ) -> Result<String, String> {
        self.setup_in(generation, &self.local_data, input, confirmation)
            .await
    }

    async fn setup_in(
        &self,
        generation: u64,
        data_dir: &Path,
        input: Input,
        confirmation: Option<Confirmation>,
    ) -> Result<String, String> {
        self.check_setup_generation(generation)?;
        let mut command = Command::new(bundled_owc()?);
        command.arg("--data").arg(data_dir);
        let bytes = match input.source {
            Source::Create(name) => {
                check_network_name(&name)?;
                command
                    .args(["network", "create"])
                    .arg(format!("--name={name}"));
                None
            }
            Source::Paste(text) if text.len() <= MAX_INVITATION + 2 => Some(text.into_bytes()),
            Source::Paste(_) => return Err("The invitation is too long.".into()),
            Source::File(path) => Some(invitation(&path).await?),
        };
        if bytes.is_some() {
            command.args(["join", "--stdin"]);
        }
        if let Some(path) = input.recovery {
            if !path.is_file() {
                return Err("Choose a fleet secret file.".into());
            }
            command.arg("--fleet-secret").arg(path);
        }
        if let Some(confirmation) = confirmation {
            command
                .args(["--yes", "--reviewed"])
                .arg(confirmation.fingerprint)
                .args(confirmation.limits.arguments());
            if confirmation.replace {
                command.arg("--replace");
            }
        } else {
            command.arg("--review");
        }
        self.check_setup_generation(generation)?;
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| LOST)?;
        if let Some(bytes) = bytes {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&bytes)
                .await
                .map_err(|_| LOST)?;
        }
        let output = timeout(REPLACE_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| LOST)?
            .map_err(|_| LOST)?;
        self.check_setup_generation(generation).map_err(|_| LOST)?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(if message.is_empty() {
                LOST.into()
            } else {
                message.trim().into()
            });
        }
        Ok(String::from_utf8(output.stdout)
            .map_err(|_| LOST)?
            .trim()
            .into())
    }

    async fn finish_setup(
        &self,
        generation: u64,
        input: Input,
        confirmation: Confirmation,
    ) -> Result<Choices, String> {
        let target = Target::local();
        let peer_id = self
            .setup_in(generation, &self.local_data, input, Some(confirmation))
            .await?;
        let peer = reads::local_peer(&self.local_data).await?.ok_or(LOST)?;
        if peer.peer_id != peer_id || !matches!(peer.state, PeerState::Running) {
            return Err(LOST.into());
        }
        self.replace(
            Some(target.clone()),
            Some(Connection { target, peer_id }),
            None,
            Some(generation),
            true,
        )
        .map_err(|_| LOST)?;
        Ok(self.snapshot())
    }

    pub(super) async fn review_delete(&self, generation: u64) -> Result<serde_json::Value, String> {
        self.check_setup_generation(generation)?;
        let args = ["peer", "delete", "--review"];
        let text = crate::run_owc(&bundled_owc()?, &self.local_data, &args).await?;
        serde_json::from_str(&text).map_err(|_| "Could not read the peer review.".into())
    }

    pub(super) async fn delete_peer(
        &self,
        generation: u64,
        fingerprint: &str,
    ) -> Result<Choices, String> {
        self.check_setup_generation(generation)?;
        let owc = bundled_owc()?;
        let args = ["peer", "delete", "--reviewed", fingerprint];
        timeout(
            REPLACE_TIMEOUT,
            crate::run_owc(&owc, &self.local_data, &args),
        )
        .await
        .map_err(|_| LOST)??;
        let saved = self.snapshot().saved;
        let local = saved.iter().find(|c| c.target == Target::local());
        self.replace(None, None, local, Some(generation), true)
            .map_err(|_| LOST)?;
        Ok(self.snapshot())
    }

    pub(crate) async fn quick_start(&self, generation: u64) -> Result<Choices, String> {
        self.check_generation(generation)?;
        if self
            .snapshot()
            .saved
            .iter()
            .any(|c| c.target == Target::local())
        {
            return Err("This computer already has a saved peer.".into());
        }
        let existing = reads::local_peer(&self.local_data).await?;
        let peer_id = match existing {
            Some(peer) if matches!(peer.state, PeerState::Running | PeerState::Incompatible) => {
                peer.peer_id
            }
            Some(peer) if matches!(peer.state, PeerState::Stopped) => {
                crate::start_peer(&bundled_owc()?, &self.local_data).await?;
                let started = reads::local_peer(&self.local_data).await?.ok_or(LOST)?;
                if started.peer_id != peer.peer_id || !matches!(started.state, PeerState::Running) {
                    return Err(LOST.into());
                }
                started.peer_id
            }
            Some(_) => return Err("An existing peer on this computer did not answer.".into()),
            None => {
                let mut command = Command::new(bundled_owc()?);
                command
                    .arg("--data")
                    .arg(&self.local_data)
                    .args(["network", "create", "--solo", "--yes"])
                    .kill_on_drop(true)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let output = timeout(Duration::from_secs(90), command.output())
                    .await
                    .map_err(|_| LOST)?
                    .map_err(|_| LOST)?;
                self.check_generation(generation).map_err(|_| LOST)?;
                if !output.status.success() {
                    let message = String::from_utf8_lossy(&output.stderr);
                    return Err(if message.trim().is_empty() {
                        LOST.into()
                    } else {
                        message.trim().into()
                    });
                }
                let started = reads::local_peer(&self.local_data).await?.ok_or(LOST)?;
                if !matches!(started.state, PeerState::Running) {
                    return Err(LOST.into());
                }
                started.peer_id
            }
        };
        let target = Target::local();
        self.replace(
            Some(target.clone()),
            Some(Connection { target, peer_id }),
            None,
            Some(generation),
            true,
        )
        .map_err(|_| LOST)?;
        Ok(self.snapshot())
    }
}

#[tauri::command]
pub async fn quick_start(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<Choices, String> {
    state.quick_start(generation).await
}

#[tauri::command]
pub async fn review_delete(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<serde_json::Value, String> {
    state.review_delete(generation).await
}

#[tauri::command]
pub async fn delete_peer(
    state: State<'_, Connections>,
    generation: u64,
    fingerprint: String,
) -> Result<Choices, String> {
    state.delete_peer(generation, &fingerprint).await
}

#[tauri::command]
pub async fn review_setup(
    state: State<'_, Connections>,
    generation: u64,
    input: Input,
) -> Result<serde_json::Value, String> {
    let text = state.setup(generation, input, None).await?;
    serde_json::from_str(&text).map_err(|_| "Could not read the setup review.".into())
}

#[tauri::command]
pub async fn finish_setup(
    state: State<'_, Connections>,
    generation: u64,
    input: Input,
    confirmation: Confirmation,
) -> Result<Choices, String> {
    state.finish_setup(generation, input, confirmation).await
}

#[tauri::command]
pub async fn network_invitation(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<String, String> {
    timeout(
        Duration::from_secs(30),
        state.session(generation)?.call(false, None, Client::invite),
    )
    .await
    .map_err(|_| "The peer did not answer. Check the connection and retry.")?
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrivateFile {
    Backup,
    Invite,
}

impl Session {
    async fn save_private(&self, kind: PrivateFile, path: &Path) -> Result<(), String> {
        self.local_folder()?;
        let saved = self.0.saved.as_ref().ok_or(CHANGED)?;
        let action = match kind {
            PrivateFile::Backup => "backup",
            PrivateFile::Invite => "invite",
        };
        let status = Command::new(bundled_owc()?)
            .kill_on_drop(true)
            .arg("--data")
            .arg(&self.0.local_data)
            .args(["fleet", action, "--expected-peer"])
            .arg(&saved.peer_id)
            .arg("--")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map_err(|_| "Could not run owc.")?;
        if status.success() {
            Ok(())
        } else {
            Err("Could not save the private file. Check this peer and choose a new, writable location. Existing files cannot be replaced.".into())
        }
    }

    async fn fleet_invitation(&self) -> Result<Zeroizing<String>, String> {
        self.local_folder()?;
        let saved = self.0.saved.as_ref().ok_or(CHANGED)?;
        let output = timeout(
            Duration::from_secs(15),
            Command::new(bundled_owc()?)
                .kill_on_drop(true)
                .arg("--data")
                .arg(&self.0.local_data)
                .args(["fleet", "invite", "--expected-peer"])
                .arg(&saved.peer_id)
                .arg("--stdout")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .map_err(|_| "The peer did not answer. Check this peer and try again.")?
        .map_err(|_| "Could not run owc.")?;
        let mut raw = Zeroizing::new(output.stdout);
        if !output.status.success() {
            drop(raw);
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(if message.trim().is_empty() {
                "Could not create a fleet invitation. Check this peer and try again.".into()
            } else {
                message.trim().into()
            });
        }
        let bytes = std::mem::take(&mut *raw);
        let mut text = match String::from_utf8(bytes) {
            Ok(text) => Zeroizing::new(text),
            Err(error) => {
                let _ = Zeroizing::new(error.into_bytes());
                return Err("Could not read the fleet invitation.".into());
            }
        };
        let trimmed_len = text.trim_end_matches(['\r', '\n']).len();
        text.truncate(trimmed_len);
        if text.is_empty() || text.len() > MAX_INVITATION || !text.starts_with("owc3") {
            return Err("Could not read the fleet invitation.".into());
        }
        Ok(text)
    }

    pub(crate) async fn copy_private_invitation(
        &self,
        clipboard: &PrivateClipboard,
    ) -> Result<ClipboardStatus, String> {
        self.local_folder()?;
        let secret = self.until_closed(self.fleet_invitation(), CHANGED).await?;
        clipboard.copy(secret)
    }
}

#[tauri::command]
pub async fn copy_private_invitation(
    state: State<'_, Connections>,
    clipboard: State<'_, PrivateClipboard>,
    generation: u64,
) -> Result<ClipboardStatus, String> {
    let session = state.session(generation)?;
    session.copy_private_invitation(&clipboard).await
}

#[tauri::command]
pub fn clear_private_invitation(
    clipboard: State<'_, PrivateClipboard>,
) -> Result<ClearOutcome, String> {
    clipboard.clear_now()
}

#[tauri::command]
pub fn private_invitation_status(clipboard: State<'_, PrivateClipboard>) -> ClipboardStatus {
    clipboard.status()
}

#[tauri::command]
pub async fn save_private_file(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    kind: PrivateFile,
) -> Result<bool, String> {
    state.session(generation)?.local_folder()?;
    let (chosen, choice) = oneshot::channel();
    let name = match kind {
        PrivateFile::Backup => "my-fleet.key",
        PrivateFile::Invite => "desktop.invitation",
    };
    app.dialog()
        .file()
        .set_file_name(name)
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(file) = choice.await.map_err(|_| "The save dialog closed.")? else {
        return Ok(false);
    };
    let path = file.into_path().map_err(|_| "Choose a local file.")?;
    let session = state.session(generation)?;
    session
        .until_closed(
            session.save_private(kind, &path),
            "The connection changed. Check whether the private file was saved.",
        )
        .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Computer(tempfile::TempDir, Connections);

    impl Drop for Computer {
        fn drop(&mut self) {
            let _ = std::process::Command::new(bundled_owc().unwrap())
                .arg("--data")
                .arg(self.0.path())
                .args(["peer", "stop"])
                .output();
        }
    }

    impl Computer {
        fn new() -> Self {
            let dir = tempfile::tempdir_in("/tmp").unwrap();
            let state = Connections::load(dir.path().join("book"), dir.path().into()).unwrap();
            Self(dir, state)
        }

        async fn review(
            &self,
            source: Source,
            recovery: Option<PathBuf>,
            action: &str,
        ) -> Confirmation {
            let text = self
                .1
                .setup(
                    self.1.snapshot().generation,
                    Input { source, recovery },
                    None,
                )
                .await
                .unwrap();
            let review: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(review["name"], "Nordic news");
            assert_eq!(review["action"], action);
            assert!(!self.0.path().join("peer").exists());
            Confirmation {
                fingerprint: review["fingerprint"].as_str().unwrap().into(),
                limits: Limits {
                    cpu_millicores: Some(19),
                    disk_bytes: review["recommended"]["disk_bytes"].as_u64(),
                    ..Default::default()
                },
                replace: !review["replaces"].is_null(),
            }
        }

        async fn finish(
            &self,
            source: Source,
            recovery: Option<PathBuf>,
            confirmation: Confirmation,
        ) -> owc_control::StatusInfo {
            let choices = self
                .1
                .finish_setup(
                    self.1.snapshot().generation,
                    Input { source, recovery },
                    confirmation,
                )
                .await
                .unwrap();
            let reopened = Connections::load(self.1.path.clone(), self.0.path().into()).unwrap();
            let session = reopened.active().unwrap();
            let status = session.inspect(true).await.unwrap().unwrap().1;
            assert_eq!(choices.saved[0].peer_id, status.peer_id);
            assert_eq!(status.contribution.cpu_millicores, Some(19));
            status
        }
    }

    #[tokio::test]
    async fn older_local_data_is_reviewed_and_deleted_only_when_confirmed() {
        let computer = Computer::new();
        let old = computer.0.path().join("networks/old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.warc.gz"), b"keep").unwrap();
        let create = || Source::Create("Nordic news".into());
        let mut reviewed = computer.review(create(), None, "create").await;
        assert!(reviewed.replace);
        reviewed.replace = false;
        let input = Input {
            source: create(),
            recovery: None,
        };
        let generation = computer.1.snapshot().generation;
        let refused = computer.1.finish_setup(generation, input, reviewed).await;
        assert!(refused.err().unwrap().contains("--replace"));
        assert_eq!(std::fs::read(old.join("a.warc.gz")).unwrap(), b"keep");
        let reviewed = computer.review(create(), None, "create").await;
        computer.finish(create(), None, reviewed).await;
        assert!(!computer.0.path().join("networks").exists());
    }

    #[tokio::test]
    async fn a_fresh_setup_reads_the_reviewed_contribution_only_in_its_network() {
        let computer = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let mut reviewed = computer.review(create(), None, "create").await;
        let recommended = reviewed.limits.disk_bytes.unwrap();
        let mut too_high = Confirmation {
            fingerprint: reviewed.fingerprint.clone(),
            limits: Limits {
                disk_bytes: Some(recommended + (1 << 30)),
                ..reviewed.limits
            },
            replace: reviewed.replace,
        };
        assert!(
            computer
                .1
                .finish_setup(
                    computer.1.snapshot().generation,
                    Input {
                        source: create(),
                        recovery: None,
                    },
                    too_high,
                )
                .await
                .is_err()
        );
        too_high = Confirmation {
            fingerprint: reviewed.fingerprint.clone(),
            limits: Limits {
                disk_bytes: None,
                ..reviewed.limits
            },
            replace: reviewed.replace,
        };
        assert!(
            computer
                .1
                .finish_setup(
                    computer.1.snapshot().generation,
                    Input {
                        source: create(),
                        recovery: None,
                    },
                    too_high,
                )
                .await
                .is_err()
        );
        let agreed = if recommended >= 2 << 30 {
            recommended - (1 << 30)
        } else {
            (recommended / 2).max(1)
        };
        reviewed.limits.disk_bytes = Some(agreed);
        let peer = computer.finish(create(), None, reviewed).await;
        let session = computer.1.active().unwrap();
        assert_eq!(
            session
                .call(false, Some("other"), Client::reports)
                .await
                .unwrap_err(),
            super::super::CHANGED
        );
        let view = session
            .call(false, Some(&peer.network_id), Client::reports)
            .await
            .unwrap();
        assert_eq!(view.connected_peer, peer.peer_id);
        assert_eq!(view.reports.len(), 1);
        assert_eq!(view.reports[0].contribution.cpu_millicores, Some(19));
        let saved: serde_json::Value = serde_json::from_slice(
            &std::fs::read(computer.0.path().join("peer/contribution.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["disk_bytes"].as_u64(), Some(agreed));
        assert_eq!(peer.contribution.disk_bytes, Some(agreed));
        assert_eq!(view.reports[0].contribution.disk_bytes, Some(agreed));
    }

    #[tokio::test]
    async fn only_reviewed_files_create_peers_and_reopening_keeps_each_identity() {
        let laptop = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let reviewed = laptop.review(create(), None, "create").await;
        let first = laptop.finish(create(), None, reviewed).await;
        let session = laptop.1.active().unwrap();
        let ticket = session.call(false, None, Client::invite).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let backup = directory.path().join("backup");
        let path = directory.path().join("invitation");
        session
            .save_private(PrivateFile::Backup, &backup)
            .await
            .unwrap();
        assert!(
            session
                .save_private(PrivateFile::Invite, &backup)
                .await
                .is_err()
        );
        session
            .save_private(PrivateFile::Invite, &path)
            .await
            .unwrap();
        let private = std::fs::read(&path).unwrap();
        let file = || Source::File(path.clone());
        let desktop = Computer::new();
        let before = desktop.review(file(), None, "fleet").await;
        std::fs::write(&path, &ticket).unwrap();
        assert!(
            desktop
                .1
                .finish_setup(
                    desktop.1.snapshot().generation,
                    Input {
                        source: file(),
                        recovery: None,
                    },
                    before
                )
                .await
                .is_err()
        );
        desktop.review(file(), None, "network").await;
        std::fs::write(&path, &private).unwrap();
        let check_private = desktop.review(file(), None, "fleet").await;
        let second = desktop.finish(file(), None, check_private).await;
        assert_eq!(first.fleet_id, second.fleet_id);
        assert_ne!(first.peer_id, second.peer_id);
        let alice = Computer::new();
        let cli = || {
            let mut command = Command::new(bundled_owc().unwrap());
            command.arg("--data").arg(alice.0.path());
            command
        };
        let mut join = cli()
            .args(["join", "--stdin", "--yes"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        join.stdin
            .take()
            .unwrap()
            .write_all(ticket.as_bytes())
            .await
            .unwrap();
        assert!(join.wait().await.unwrap().success());
        let third = Client::connect(&owc_control::peer_dir(alice.0.path()))
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        assert_eq!(first.network_id, third.network_id);
        assert_ne!(first.fleet_id, third.fleet_id);
        let fresh = cli().args(["network", "invite"]).output().await.unwrap();
        let join = || Source::Paste(String::from_utf8(fresh.stdout.clone()).unwrap());
        let recovered = Computer::new();
        let reviewed = recovered
            .review(join(), Some(backup.clone()), "recover")
            .await;
        let fourth = recovered.finish(join(), Some(backup), reviewed).await;
        assert_eq!(fourth.fleet_id, first.fleet_id);
        assert_ne!(fourth.peer_id, first.peer_id);
    }

    #[tokio::test]
    async fn connecting_to_an_empty_folder_or_confirming_after_switching_never_creates_a_peer() {
        let computer = Computer::new();
        let source = || Source::Create("Nordic news".into());
        let confirmation = computer.review(source(), None, "create").await;
        let generation = computer.1.snapshot().generation;
        computer
            .1
            .select(generation, Some(Target::local()))
            .unwrap();
        assert!(computer.1.active().unwrap().start().await.is_err());
        assert!(
            computer
                .1
                .finish_setup(
                    generation,
                    Input {
                        source: source(),
                        recovery: None,
                    },
                    confirmation
                )
                .await
                .is_err()
        );
        assert!(!computer.0.path().join("peer").exists());
    }

    #[tokio::test]
    async fn private_invitation_copy_refuses_remote_ssh_and_copies_local_peer_for_joining() {
        use crate::clipboard::{
            PRIVATE_CLIPBOARD_TTL,
            tests::{FakeClipboard, FakeClock},
        };
        use std::sync::Arc;

        let backend = Arc::new(FakeClipboard::default());
        let clock = Arc::new(FakeClock::default());
        let clipboard =
            PrivateClipboard::with_parts(backend.clone(), clock.clone(), PRIVATE_CLIPBOARD_TTL);

        let remote_dir = tempfile::tempdir_in("/tmp").unwrap();
        let remote_state =
            Connections::load(remote_dir.path().join("book"), remote_dir.path().into()).unwrap();
        let remote_target = Target {
            ssh: Some("vps".into()),
            data: None,
        };
        remote_state
            .replace(
                Some(remote_target.clone()),
                Some(Connection {
                    target: remote_target,
                    peer_id: "remote-peer".into(),
                }),
                None,
                None,
                true,
            )
            .unwrap();
        let refused = remote_state
            .active()
            .unwrap()
            .copy_private_invitation(&clipboard)
            .await
            .unwrap_err();
        assert!(refused.contains("local connection"), "{refused}");
        assert_eq!(backend.text(), None);
        assert!(!clipboard.status().active);

        let laptop = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let reviewed = laptop.review(create(), None, "create").await;
        let first = laptop.finish(create(), None, reviewed).await;
        let session = laptop.1.active().unwrap();

        let status = session.copy_private_invitation(&clipboard).await.unwrap();
        assert!(status.active);
        assert_eq!(status.remaining_ms, 90_000);
        assert!(backend.concealed());
        let ticket = backend.text().unwrap();
        assert!(ticket.starts_with("owc3"));
        let status_json = serde_json::to_string(&status).unwrap();
        assert!(!status_json.contains(&ticket));

        let desktop = Computer::new();
        let check = desktop
            .review(Source::Paste(ticket.clone()), None, "fleet")
            .await;
        let second = desktop
            .finish(Source::Paste(ticket.clone()), None, check)
            .await;
        assert_eq!(second.network_id, first.network_id);
        assert_eq!(second.fleet_id, first.fleet_id);
        assert_ne!(second.peer_id, first.peer_id);

        let logs = crate::recent_logs(&session, None).await.unwrap();
        let logs_json = serde_json::to_string(&logs).unwrap();
        assert!(!logs_json.contains(&ticket));

        clock.advance(PRIVATE_CLIPBOARD_TTL).await;
        assert_eq!(backend.text(), None);
        assert!(!clipboard.status().active);
    }

    #[tokio::test]
    async fn quick_start_starts_solo_and_promotes_in_place_without_disconnecting() {
        let computer = Computer::new();
        let choices = computer
            .1
            .quick_start(computer.1.snapshot().generation)
            .await
            .unwrap();
        assert_eq!(choices.saved.len(), 1);
        assert_eq!(choices.selected, Some(Target::local()));
        let solo_id = choices.saved[0].peer_id.clone();
        let status = computer
            .1
            .active()
            .unwrap()
            .inspect(true)
            .await
            .unwrap()
            .unwrap()
            .1;
        assert!(status.is_solo());

        let generation = computer.1.snapshot().generation;
        let review_text = computer
            .1
            .setup(
                generation,
                Input {
                    source: Source::Create("Team Archive".into()),
                    recovery: None,
                },
                None,
            )
            .await
            .unwrap();
        let review: serde_json::Value = serde_json::from_str(&review_text).unwrap();
        assert_eq!(review["action"], "promote");
        assert!(review["replaces"].is_null());

        let promoted = computer
            .1
            .finish_setup(
                generation,
                Input {
                    source: Source::Create("Team Archive".into()),
                    recovery: None,
                },
                Confirmation {
                    fingerprint: review["fingerprint"].as_str().unwrap().into(),
                    limits: Limits {
                        cpu_millicores: Some(19),
                        disk_bytes: review["recommended"]["disk_bytes"]
                            .as_u64()
                            .map(|n| (n / 2).max(1)),
                        ..Default::default()
                    },
                    replace: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(promoted.saved.len(), 1);
        assert_eq!(promoted.saved[0].peer_id, solo_id);
        assert_eq!(promoted.selected, Some(Target::local()));
        let after = computer
            .1
            .active()
            .unwrap()
            .inspect(true)
            .await
            .unwrap()
            .unwrap()
            .1;
        assert!(!after.is_solo());
        assert_eq!(after.name.as_deref(), Some("Team Archive"));

        let another = || Input {
            source: Source::Create("Another".into()),
            recovery: None,
        };
        let text = computer
            .1
            .setup(promoted.generation, another(), None)
            .await
            .unwrap();
        let review: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(review["replaces"]["network"], "Team Archive");
        let confirm = |replace| Confirmation {
            fingerprint: review["fingerprint"].as_str().unwrap().into(),
            limits: Limits {
                cpu_millicores: Some(19),
                disk_bytes: review["recommended"]["disk_bytes"]
                    .as_u64()
                    .map(|n| (n / 2).max(1)),
                ..Default::default()
            },
            replace,
        };
        assert!(
            computer
                .1
                .finish_setup(promoted.generation, another(), confirm(false))
                .await
                .is_err()
        );
        assert_eq!(computer.1.snapshot().generation, promoted.generation);
        let moved = computer
            .1
            .finish_setup(promoted.generation, another(), confirm(true))
            .await
            .unwrap();
        assert_eq!(moved.selected, Some(Target::local()));
        assert_ne!(moved.saved[0].peer_id, solo_id);
        let now = computer.1.active().unwrap().status().await.unwrap();
        assert_eq!(now.network, "Another");
    }

    #[test]
    fn loading_drops_legacy_managed_local_peers_while_keeping_local_and_ssh() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("computers.json");
        let legacy = serde_json::json!({
            "saved": [
                { "target": { "ssh": null, "data": null }, "peerId": "local-peer" },
                { "target": { "ssh": null, "data": "my-corpus" }, "peerId": "managed-peer" },
                { "target": { "ssh": "vps", "data": "/srv/owc" }, "peerId": "remote-peer" }
            ],
            "selected": { "ssh": null, "data": "my-corpus" }
        });
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let loaded = Connections::load(path.clone(), dir.path().into()).unwrap();
        let snap = loaded.snapshot();
        assert_eq!(snap.saved.len(), 2);
        assert_eq!(snap.saved[0].target, Target::local());
        assert_eq!(
            snap.saved[1].target,
            Target {
                ssh: Some("vps".into()),
                data: Some("/srv/owc".into()),
            }
        );
        assert_eq!(snap.selected, Some(Target::local()));
        let persisted: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(persisted["saved"].as_array().unwrap().len(), 2);

        let ssh_only_path = dir.path().join("computers-ssh.json");
        let ssh_only = serde_json::json!({
            "saved": [
                { "target": { "ssh": null, "data": "my-corpus" }, "peerId": "managed-peer" },
                { "target": { "ssh": "vps", "data": "/srv/owc" }, "peerId": "remote-peer" }
            ],
            "selected": { "ssh": null, "data": "my-corpus" }
        });
        std::fs::write(&ssh_only_path, serde_json::to_vec(&ssh_only).unwrap()).unwrap();
        let ssh_loaded = Connections::load(ssh_only_path, dir.path().into()).unwrap();
        assert_eq!(ssh_loaded.snapshot().saved.len(), 1);
        assert_eq!(ssh_loaded.snapshot().selected, None);
    }
}
