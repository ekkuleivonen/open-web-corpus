use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use owc_control::{Client, MAX_INVITATION_INPUT, check_network_name};
use serde::Deserialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::oneshot,
    time::timeout,
};

use super::{CHANGED, Choices, Connection, Connections, Target};
use crate::{
    bundled_owc,
    reads::{self, PeerState},
};

const LOST: &str = "Setup interrupted. Check this computer’s peer before trying again.";
const REVIEW_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Create(String),
    Solo,
    Paste(String),
    File(PathBuf),
}

#[derive(Deserialize)]
pub struct Input {
    source: Source,
}

pub use owc_control::fleet::Amounts as Limits;

#[derive(Deserialize)]
pub struct Confirmation {
    fingerprint: String,
    limits: Limits,
    replace: bool,
    discard: bool,
}

#[tauri::command]
pub async fn choose_setup_file(app: AppHandle) -> Result<Option<PathBuf>, String> {
    let (chosen, choice) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("Open invitation")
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
    if !meta.is_file() || meta.len() > MAX_INVITATION_INPUT as u64 {
        return Err(invalid.into());
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| invalid)?
        .take(MAX_INVITATION_INPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| invalid)?;
    if bytes.len() > MAX_INVITATION_INPUT {
        return Err(invalid.into());
    }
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
        let (stdout, _) = self
            .setup_in(generation, &self.local_data, input, confirmation)
            .await?;
        Ok(stdout)
    }

    async fn setup_in(
        &self,
        generation: u64,
        data_dir: &Path,
        input: Input,
        confirmation: Option<Confirmation>,
    ) -> Result<(String, Option<String>), String> {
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
            Source::Solo => {
                command.args(["network", "create", "--solo"]);
                None
            }
            Source::Paste(text) if text.len() <= MAX_INVITATION_INPUT => Some(text.into_bytes()),
            Source::Paste(_) => return Err("The invitation is too long.".into()),
            Source::File(path) => Some(invitation(&path).await?),
        };
        if bytes.is_some() {
            command.args(["join", "--stdin"]);
        }
        let limit = if confirmation.is_some() {
            crate::computers::LIMIT
        } else {
            REVIEW_TIMEOUT
        };
        if let Some(confirmation) = confirmation {
            command
                .args(["--yes", "--reviewed"])
                .arg(confirmation.fingerprint)
                .args(confirmation.limits.arguments());
            if confirmation.replace {
                command.arg("--replace");
            }
            if confirmation.discard {
                command.arg("--discard");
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
        let output = timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| LOST)?
            .map_err(|_| LOST)?;
        self.check_setup_generation(generation).map_err(|_| LOST)?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            let message = stderr.rsplit("owc: ").next().unwrap_or_default().trim();
            return Err(if message.is_empty() {
                LOST.into()
            } else {
                message.into()
            });
        }
        let notice = owc_control::service::extract_service_notice(&stderr);
        Ok((
            String::from_utf8(output.stdout)
                .map_err(|_| LOST)?
                .trim()
                .into(),
            notice,
        ))
    }

    #[cfg(test)]
    async fn finish_setup(
        &self,
        generation: u64,
        input: Input,
        confirmation: Confirmation,
    ) -> Result<Choices, String> {
        let (choices, _) = self
            .finish_setup_with_notice(generation, input, confirmation)
            .await?;
        Ok(choices)
    }

    async fn finish_setup_with_notice(
        &self,
        generation: u64,
        input: Input,
        confirmation: Confirmation,
    ) -> Result<(Choices, Option<String>), String> {
        let target = Target::local();
        let has_pending_remote = self
            .snapshot()
            .saved
            .iter()
            .any(|c| c.target.ssh.is_some() && c.pending.is_some());
        let mut clear_pending = matches!(input.source, Source::Solo);
        if !clear_pending && has_pending_remote {
            clear_pending = match Client::connect(&owc_control::peer_dir(&self.local_data)).await {
                Ok(client) => client
                    .status()
                    .await
                    .ok()
                    .and_then(|info| info.effective_lock())
                    .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork),
                Err(_) => self
                    .review_delete(generation)
                    .await
                    .ok()
                    .and_then(|review| review["removed"].as_bool())
                    .unwrap_or(false),
            };
        }
        let (peer_id, notice) = self
            .setup_in(generation, &self.local_data, input, Some(confirmation))
            .await?;
        let peer = reads::local_peer(&self.local_data).await?.ok_or(LOST)?;
        if peer.peer_id != peer_id || !matches!(peer.state, PeerState::Running) {
            return Err(LOST.into());
        }
        let local = Connection {
            target: target.clone(),
            peer_id,
            pending: None,
            name: None,
        };
        if clear_pending || peer.solo {
            self.replace_clearing_pending(Some(target), Some(local), Some(generation))
        } else {
            self.replace(Some(target), Some(local), None, Some(generation), true)
        }
        .map_err(|_| LOST)?;
        Ok((self.snapshot(), notice))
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
        discard: bool,
        app: Option<&AppHandle>,
    ) -> Result<Choices, String> {
        self.check_setup_generation(generation)?;
        let mut args = vec!["peer", "delete", "--reviewed", fingerprint];
        if discard {
            args.push("--discard");
        }
        crate::computers::remove(app, &self.local_data, &args, fingerprint, "").await?;
        self.forget_local(generation).map_err(|_| LOST.into())
    }

    #[cfg(test)]
    pub(crate) async fn quick_start(&self, generation: u64) -> Result<Choices, String> {
        let (choices, _) = self.quick_start_with_notice(generation).await?;
        Ok(choices)
    }

    pub(crate) async fn quick_start_with_notice(
        &self,
        generation: u64,
    ) -> Result<(Choices, Option<String>), String> {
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
        let (peer_id, notice) = match existing {
            Some(peer)
                if matches!(
                    peer.state,
                    PeerState::Running | PeerState::Stopped | PeerState::Incompatible
                ) =>
            {
                (peer.peer_id, None)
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
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !output.status.success() {
                    return Err(if stderr.trim().is_empty() {
                        LOST.into()
                    } else {
                        stderr.trim().into()
                    });
                }
                let notice = owc_control::service::extract_service_notice(&stderr);
                let started = reads::local_peer(&self.local_data).await?.ok_or(LOST)?;
                if !matches!(started.state, PeerState::Running) {
                    return Err(LOST.into());
                }
                (started.peer_id, notice)
            }
        };
        let target = Target::local();
        self.replace(
            Some(target.clone()),
            Some(Connection {
                target,
                peer_id,
                pending: None,
                name: None,
            }),
            None,
            Some(generation),
            true,
        )
        .map_err(|_| LOST)?;
        Ok((self.snapshot(), notice))
    }
}

#[tauri::command]
pub async fn quick_start(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
) -> Result<Choices, String> {
    let (choices, notice) = state.quick_start_with_notice(generation).await?;
    crate::show_service_notice(Some(&app), notice);
    Ok(choices)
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
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    fingerprint: String,
    discard: bool,
) -> Result<Choices, String> {
    state
        .delete_peer(generation, &fingerprint, discard, Some(&app))
        .await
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
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    input: Input,
    confirmation: Confirmation,
) -> Result<Choices, String> {
    let (choices, notice) = state
        .finish_setup_with_notice(generation, input, confirmation)
        .await?;
    crate::show_service_notice(Some(&app), notice);
    Ok(choices)
}

#[tauri::command]
pub fn suggested_network_name() -> Option<String> {
    owc_control::suggested_network_name()
}

#[tauri::command]
pub async fn network_invitation(
    state: State<'_, Connections>,
    generation: u64,
    name: Option<String>,
) -> Result<String, String> {
    timeout(
        Duration::from_secs(30),
        state
            .session(generation)?
            .call(false, None, |client| client.invite(name)),
    )
    .await
    .map_err(|_| "The peer did not answer. Check the connection and retry.")?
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

        async fn review(&self, source: Source, action: &str) -> Confirmation {
            let text = self
                .1
                .setup(self.1.snapshot().generation, Input { source }, None)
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
                discard: false,
            }
        }

        async fn finish(
            &self,
            source: Source,
            confirmation: Confirmation,
        ) -> owc_control::StatusInfo {
            let choices = self
                .1
                .finish_setup(self.1.snapshot().generation, Input { source }, confirmation)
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
    async fn older_local_data_is_set_aside_and_never_deleted() {
        let computer = Computer::new();
        let old = computer.0.path().join("networks/old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.warc.gz"), b"keep").unwrap();
        let create = || Source::Create("Nordic news".into());
        let reviewed = computer.review(create(), "create").await;
        assert!(!reviewed.replace);
        computer.finish(create(), reviewed).await;
        assert!(!computer.0.path().join("networks").exists());
        let kept = computer.0.path().join("older-data/networks/old/a.warc.gz");
        assert_eq!(std::fs::read(kept).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn a_fresh_setup_reads_the_reviewed_contribution_only_in_its_network() {
        let computer = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let mut reviewed = computer.review(create(), "create").await;
        let recommended = reviewed.limits.disk_bytes.unwrap();
        let mut too_high = Confirmation {
            fingerprint: reviewed.fingerprint.clone(),
            limits: Limits {
                disk_bytes: Some(recommended + (1 << 30)),
                ..reviewed.limits
            },
            replace: reviewed.replace,
            discard: false,
        };
        assert!(
            computer
                .1
                .finish_setup(
                    computer.1.snapshot().generation,
                    Input { source: create() },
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
            discard: false,
        };
        assert!(
            computer
                .1
                .finish_setup(
                    computer.1.snapshot().generation,
                    Input { source: create() },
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
        let peer = computer.finish(create(), reviewed).await;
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
        let reviewed = laptop.review(create(), "create").await;
        let first = laptop.finish(create(), reviewed).await;
        let session = laptop.1.active().unwrap();
        let ticket = session
            .call(false, None, |client| client.invite(None))
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("invitation");
        let invite = ["fleet", "invite", path.to_str().unwrap()];
        crate::run_owc(&bundled_owc().unwrap(), laptop.0.path(), &invite)
            .await
            .unwrap();
        let private = std::fs::read(&path).unwrap();
        let file = || Source::File(path.clone());
        let desktop = Computer::new();
        let before = desktop.review(file(), "fleet").await;
        std::fs::write(&path, &ticket).unwrap();
        assert!(
            desktop
                .1
                .finish_setup(
                    desktop.1.snapshot().generation,
                    Input { source: file() },
                    before
                )
                .await
                .is_err()
        );
        desktop.review(file(), "network").await;
        std::fs::write(&path, &private).unwrap();
        let check_private = desktop.review(file(), "fleet").await;
        let second = desktop.finish(file(), check_private).await;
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
    }

    #[tokio::test]
    async fn connecting_to_an_empty_folder_or_confirming_after_switching_never_creates_a_peer() {
        let computer = Computer::new();
        let source = || Source::Create("Nordic news".into());
        let confirmation = computer.review(source(), "create").await;
        let generation = computer.1.snapshot().generation;
        computer
            .1
            .select(generation, Some(Target::local()))
            .unwrap();
        assert!(computer.1.active().unwrap().start().await.is_err());
        assert!(
            computer
                .1
                .finish_setup(generation, Input { source: source() }, confirmation)
                .await
                .is_err()
        );
        assert!(!computer.0.path().join("peer").exists());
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
                    discard: false,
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
            discard: false,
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

    #[tokio::test]
    async fn wrapped_invitations_work_when_pasted_or_opened_and_damaged_ones_fail() {
        let laptop = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let reviewed = laptop.review(create(), "create").await;
        let first = laptop.finish(create(), reviewed).await;
        let session = laptop.1.active().unwrap();
        let ticket = session
            .call(false, None, |client| client.invite(None))
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("invitation");
        let invite = ["fleet", "invite", path.to_str().unwrap()];
        crate::run_owc(&bundled_owc().unwrap(), laptop.0.path(), &invite)
            .await
            .unwrap();
        let private = std::fs::read_to_string(&path).unwrap();
        let wrap = |text: &str| {
            text.trim()
                .as_bytes()
                .chunks(39)
                .enumerate()
                .map(|(i, chunk)| {
                    let s = std::str::from_utf8(chunk).unwrap();
                    match i % 3 {
                        0 => format!("{s}\n"),
                        1 => format!("  {s}\r\n"),
                        _ => format!("\t{s} \n"),
                    }
                })
                .collect::<String>()
        };

        let wrapped_network = wrap(&ticket);
        let pasted = Computer::new();
        let review = pasted
            .review(Source::Paste(wrapped_network.clone()), "network")
            .await;
        let joined = pasted.finish(Source::Paste(wrapped_network), review).await;
        assert_eq!(joined.network_id, first.network_id);
        assert_ne!(joined.fleet_id, first.fleet_id);

        let wrapped_fleet = wrap(&private);
        std::fs::write(&path, &wrapped_fleet).unwrap();
        let opened = Computer::new();
        let review = opened.review(Source::File(path.clone()), "fleet").await;
        let joined_fleet = opened.finish(Source::File(path.clone()), review).await;
        assert_eq!(joined_fleet.network_id, first.network_id);
        assert_eq!(joined_fleet.fleet_id, first.fleet_id);

        let mut tampered = ticket.as_bytes().to_owned();
        let mid = tampered.len() / 2;
        tampered[mid] = if tampered[mid] == b'a' { b'b' } else { b'a' };
        let tampered = wrap(std::str::from_utf8(&tampered).unwrap());
        let truncated = wrap(&ticket[..ticket.len() - 5]);
        let checker = Computer::new();
        for bad in [Source::Paste(tampered), Source::Paste(truncated.clone())] {
            assert!(
                checker
                    .1
                    .setup(checker.1.snapshot().generation, Input { source: bad }, None)
                    .await
                    .is_err()
            );
        }
        std::fs::write(&path, truncated).unwrap();
        assert!(
            checker
                .1
                .setup(
                    checker.1.snapshot().generation,
                    Input {
                        source: Source::File(path),
                    },
                    None,
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_removed_peer_can_rejoin_or_start_afresh_in_solo_mode_through_desktop_setup() {
        let host = Computer::new();
        let create = || Source::Create("Nordic news".into());
        let reviewed = host.review(create(), "create").await;
        let first = host.finish(create(), reviewed).await;

        let invite_dir = tempfile::tempdir().unwrap();
        let invite_path = invite_dir.path().join("fleet.invite");
        crate::run_owc(
            &bundled_owc().unwrap(),
            host.0.path(),
            &["fleet", "invite", invite_path.to_str().unwrap()],
        )
        .await
        .unwrap();
        let fleet_ticket = std::fs::read_to_string(&invite_path).unwrap();

        let member = Computer::new();
        let review_join = member
            .review(Source::Paste(fleet_ticket.clone()), "fleet")
            .await;
        let joined = member
            .finish(Source::Paste(fleet_ticket.clone()), review_join)
            .await;
        assert_eq!(joined.network_id, first.network_id);
        assert_eq!(joined.fleet_id, first.fleet_id);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let status = host
                .1
                .active()
                .unwrap()
                .inspect(true)
                .await
                .unwrap()
                .unwrap()
                .1;
            if status.neighbours.contains_key(&joined.peer_id) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        crate::run_owc(
            &bundled_owc().unwrap(),
            host.0.path(),
            &["fleet", "remove", &joined.peer_id],
        )
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let status = member
                .1
                .active()
                .unwrap()
                .inspect(true)
                .await
                .unwrap()
                .unwrap()
                .1;
            if status
                .effective_lock()
                .is_some_and(|l| l.reason == owc_control::LockReason::RemovedFromNetwork)
            {
                assert_eq!(status.waiting(), None);
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let generation = member.1.snapshot().generation;
        member
            .1
            .change_saved(generation, |saved| {
                saved.push(Connection {
                    target: Target {
                        ssh: Some("studio".into()),
                        data: None,
                    },
                    peer_id: first.peer_id.clone(),
                    pending: Some(crate::connection::Pending::Move),
                    name: Some("Studio".into()),
                });
            })
            .unwrap();
        let review_text = member
            .1
            .setup(
                generation,
                Input {
                    source: Source::Paste(fleet_ticket.clone()),
                },
                None,
            )
            .await
            .unwrap();
        let review: serde_json::Value = serde_json::from_str(&review_text).unwrap();
        assert_eq!(review["action"], "fleet");
        assert!(!review["moves"].is_null());
        let rejoined_choices = member
            .1
            .finish_setup(
                generation,
                Input {
                    source: Source::Paste(fleet_ticket),
                },
                Confirmation {
                    fingerprint: review["fingerprint"].as_str().unwrap().into(),
                    limits: Limits::default(),
                    replace: false,
                    discard: false,
                },
            )
            .await
            .unwrap();
        assert!(
            rejoined_choices
                .saved
                .iter()
                .filter(|c| c.target.ssh.is_some())
                .all(|c| c.pending.is_none())
        );
        let rejoined = member
            .1
            .active()
            .unwrap()
            .inspect(true)
            .await
            .unwrap()
            .unwrap()
            .1;
        assert_ne!(rejoined.peer_id, joined.peer_id);
        assert_eq!(rejoined.network_id, first.network_id);
        assert_eq!(rejoined.fleet_id, first.fleet_id);
        assert_ne!(
            rejoined.effective_lock().map(|l| l.reason),
            Some(owc_control::LockReason::RemovedFromNetwork)
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let status = host
                .1
                .active()
                .unwrap()
                .inspect(true)
                .await
                .unwrap()
                .unwrap()
                .1;
            if status.neighbours.contains_key(&rejoined.peer_id)
                && !member.0.path().join("solo-import").exists()
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        crate::run_owc(
            &bundled_owc().unwrap(),
            host.0.path(),
            &["fleet", "remove", &rejoined.peer_id],
        )
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let status = member
                .1
                .active()
                .unwrap()
                .inspect(true)
                .await
                .unwrap()
                .unwrap()
                .1;
            if status
                .effective_lock()
                .is_some_and(|l| l.reason == owc_control::LockReason::RemovedFromNetwork)
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        member
            .1
            .change_saved(rejoined_choices.generation, |saved| {
                for entry in saved {
                    if entry.target.ssh.is_some() {
                        entry.pending = Some(crate::connection::Pending::Move);
                    }
                }
            })
            .unwrap();
        let solo_review_text = member
            .1
            .setup(
                rejoined_choices.generation,
                Input {
                    source: Source::Solo,
                },
                None,
            )
            .await
            .unwrap();
        let solo_review: serde_json::Value = serde_json::from_str(&solo_review_text).unwrap();
        assert_eq!(solo_review["action"], "solo");
        assert!(!solo_review["moves"].is_null());
        let solo_choices = member
            .1
            .finish_setup(
                rejoined_choices.generation,
                Input {
                    source: Source::Solo,
                },
                Confirmation {
                    fingerprint: solo_review["fingerprint"].as_str().unwrap().into(),
                    limits: Limits::default(),
                    replace: false,
                    discard: false,
                },
            )
            .await
            .unwrap();
        assert!(
            solo_choices
                .saved
                .iter()
                .filter(|c| c.target.ssh.is_some())
                .all(|c| c.pending.is_none())
        );
        let reopened = Connections::load(member.1.path.clone(), member.0.path().into()).unwrap();
        assert!(
            reopened
                .snapshot()
                .saved
                .iter()
                .filter(|c| c.target.ssh.is_some())
                .all(|c| c.pending.is_none())
        );
        let solo = member
            .1
            .active()
            .unwrap()
            .inspect(true)
            .await
            .unwrap()
            .unwrap()
            .1;
        assert!(solo.is_solo());
        assert_ne!(solo.peer_id, rejoined.peer_id);
        assert_ne!(
            solo.effective_lock().map(|l| l.reason),
            Some(owc_control::LockReason::RemovedFromNetwork)
        );
    }

    #[tokio::test]
    async fn quick_start_leaves_an_already_stopped_peer_stopped() {
        let computer = Computer::new();
        crate::run_owc(
            &bundled_owc().unwrap(),
            computer.0.path(),
            &["network", "create", "--yes", "--no-start"],
        )
        .await
        .unwrap();
        let before = reads::local_peer(computer.0.path()).await.unwrap().unwrap();
        assert_eq!(before.state, PeerState::Stopped);

        let choices = computer
            .1
            .quick_start(computer.1.snapshot().generation)
            .await
            .unwrap();
        assert_eq!(choices.selected, Some(Target::local()));
        assert_eq!(choices.saved.len(), 1);
        assert_eq!(choices.saved[0].peer_id, before.peer_id);

        let after = reads::local_peer(computer.0.path()).await.unwrap().unwrap();
        assert_eq!(after.state, PeerState::Stopped);
        let status = computer.1.active().unwrap().status().await.unwrap();
        assert!(status.peer.is_none());
    }
}
