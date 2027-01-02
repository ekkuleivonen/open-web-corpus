use super::{Peer, PeerState, Remote, remote_command};
use crate::connection::{Target, fleet::Member};
use owc_control::PROTOCOL_VERSION;
use owc_control::remote::{MANUAL, quote, status, with_installer};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

const LOST: &str =
    "Update interrupted. Check the installed version and peer states before doing anything else.";
const CHANGED: &str =
    "The installation, peer identities or states changed. Check again before continuing.";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installation {
    ssh: String,
    user: String,
    home: String,
    data: String,
    boot: String,
    version: String,
    protocol: Option<u32>,
    peer: Option<Peer>,
    #[serde(default)]
    desktop: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    installed: Installation,
    proposed: &'static str,
    protocol: u32,
    blocked: Option<String>,
}

impl Installation {
    fn eligible(&self) -> Result<(), String> {
        if self.data != format!("{}/.local/share/owc", self.home) {
            return Err(MANUAL.into());
        }
        if self.desktop {
            return Err(
                "This owc belongs to the Open Web Corpus desktop app. Update the desktop app on that computer so both stay in sync."
                    .into(),
            );
        }
        let current = Version::parse(&self.version).map_err(|_| MANUAL)?;
        let proposed = Version::parse(VERSION).unwrap();
        if current > proposed || self.protocol.is_some_and(|p| p > PROTOCOL_VERSION) {
            return Err("Update the desktop app instead. The remote installation is newer.".into());
        }
        if current == proposed && self.protocol == Some(PROTOCOL_VERSION) {
            return Err("Already on the app’s release.".into());
        }
        if self
            .peer
            .as_ref()
            .is_some_and(|n| matches!(n.state, PeerState::Unresponsive | PeerState::Incompatible))
        {
            return Err(format!(
                "A peer is not answering or runs a different version. {MANUAL}"
            ));
        }
        Ok(())
    }

    fn review(self) -> Review {
        Review {
            blocked: self.eligible().err(),
            installed: self,
            proposed: VERSION,
            protocol: PROTOCOL_VERSION,
        }
    }
}

fn open(command: Command, action: &str, data: Option<&str>) -> Result<Remote, String> {
    if data.is_some_and(|path| !path.starts_with('/') || path.chars().any(char::is_control)) {
        return Err(
            "Enter an absolute data folder starting with /, or leave it blank for the default."
                .into(),
        );
    }
    let data = quote(data.unwrap_or_default());
    let body = with_installer(include_str!("update.sh"));
    let mut remote = Remote::spawn(
        command,
        format!("exec sh -c {} update {action} {data}", quote(&body)),
    )?;
    remote.lost = if action == "inspect" {
        "SSH check interrupted. No change requested."
    } else {
        LOST
    };
    Ok(remote)
}

async fn inventory(remote: &mut Remote, ssh: &str) -> Result<Installation, String> {
    let header = remote.line().await?;
    let fields: Vec<_> = header.split('\t').collect();
    let (user, home, release, data, boot, desktop) = match fields.as_slice() {
        [user, home, release, data, boot] => (*user, *home, *release, *data, *boot, false),
        [user, home, release, data, boot, "headless"] => {
            (*user, *home, *release, *data, *boot, false)
        }
        [user, home, release, data, boot, "desktop"] => {
            (*user, *home, *release, *data, *boot, true)
        }
        _ => return Err(MANUAL.into()),
    };
    let version = release.strip_prefix("owc ").ok_or(MANUAL)?;
    let status = status(remote.line().await?.as_bytes()).map_err(|_| MANUAL)?;
    let peer = status.peer.map(|peer| Peer {
        fleet_ids: Default::default(),
        removed: Vec::new(),
        moving: None,
        ..peer
    });
    if boot.is_empty()
        || !data.starts_with('/')
        || data.chars().any(char::is_control)
        || !home.starts_with('/')
        || home.chars().any(char::is_control)
        || user.is_empty()
    {
        return Err(MANUAL.into());
    }
    Ok(Installation {
        ssh: ssh.into(),
        user: user.to_string(),
        home: home.to_string(),
        data: data.to_string(),
        boot: boot.to_string(),
        version: version.into(),
        protocol: status.control_protocol,
        peer,
        desktop,
    })
}

async fn send(remote: &mut Remote, action: &str) -> Result<(), String> {
    remote
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{action}\n").as_bytes())
        .await
        .map_err(|_| remote.lost.into())
}

async fn verify(remote: &mut Remote, expected: &Installation) -> Result<(), String> {
    if inventory(remote, &expected.ssh).await? != *expected {
        return Err(CHANGED.into());
    }
    Ok(())
}

async fn inspect(command: Command, ssh: &str) -> Result<Review, String> {
    inspect_at(command, ssh, None).await
}

async fn inspect_at(command: Command, ssh: &str, data: Option<&str>) -> Result<Review, String> {
    let mut remote = open(command, "inspect", data)?;
    let installed = inventory(&mut remote, ssh).await?;
    remote.finish().await?;
    Ok(installed.review())
}

#[cfg(all(test, unix))]
async fn apply(command: Command, confirmed: &Installation) -> Result<(), String> {
    apply_with_notice(command, confirmed).await.map(|_| ())
}

async fn apply_with_notice(
    command: Command,
    confirmed: &Installation,
) -> Result<Option<String>, String> {
    let mut remote = open(command, "apply", None)?;
    verify(&mut remote, confirmed).await?;
    confirmed.eligible()?;
    send(&mut remote, "stage").await?;
    let mut staged = inventory(&mut remote, &confirmed.ssh).await?;
    let mut expected = confirmed.clone();
    let mut upgraded = confirmed.clone();
    upgraded.version = VERSION.into();
    upgraded.protocol = Some(PROTOCOL_VERSION);
    let running = confirmed
        .peer
        .as_ref()
        .is_some_and(|p| p.state == PeerState::Running);
    if running
        && let Some(peer) = &mut staged.peer
        && matches!(
            peer.state,
            PeerState::Unresponsive | PeerState::Incompatible
        )
    {
        peer.state = PeerState::Running;
    }
    if staged != upgraded {
        return Err("The download does not match the app’s release, protocol or peer identity. No peer stopped.".into());
    }
    verify(&mut remote, confirmed).await?;
    send(&mut remote, "browser").await?;
    if remote.line().await? != "ok" {
        return Err(LOST.into());
    }
    verify(&mut remote, confirmed).await?;
    if running {
        send(&mut remote, "stop").await?;
        if remote.line().await? != "ok" {
            return Err("Could not stop the peer. Check peer status before retrying.".into());
        }
        expected.peer.as_mut().unwrap().state = PeerState::Stopped;
        verify(&mut remote, &expected)
            .await
            .map_err(|e| format!("After stopping the peer: {e}"))?;
    }
    send(&mut remote, "replace").await?;
    expected.version = upgraded.version.clone();
    expected.protocol = upgraded.protocol;
    verify(&mut remote, &expected).await?;
    if running {
        send(&mut remote, "start").await?;
        let ok = remote.line().await? == "ok";
        let actual = inventory(&mut remote, &expected.ssh).await?;
        if actual != upgraded && actual != expected {
            return Err(format!("After restarting the peer: {CHANGED}"));
        }
        if !ok || actual != upgraded {
            return Err("Restart not confirmed. Check the peer log and the peer ID. Use Start peer only if stopped.".into());
        }
    }
    send(&mut remote, "done").await?;
    remote.finish().await?;
    Ok(remote
        .notice()
        .map(|notice| format!("On {}: {notice}", confirmed.ssh)))
}

pub async fn bring_up_to_date(ssh: &str) -> Result<Option<String>, String> {
    timeout(Duration::from_secs(300), async {
        let review = inspect(remote_command(ssh)?, ssh).await?;
        if let Some(blocked) = review.blocked {
            return Err(blocked);
        }
        apply_with_notice(remote_command(ssh)?, &review.installed).await
    })
    .await
    .map_err(|_| LOST)?
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Start,
    Stop,
    Restart,
    Update,
}

fn target(installation: &Installation, member: &Member) -> Result<(), String> {
    let peer = installation.peer.as_ref().ok_or(CHANGED)?;
    if peer.network_id != member.network_id
        || peer.fleet_id.as_ref() != Some(&member.fleet_id)
        || peer.peer_id != member.peer_id
    {
        return Err("This is not the selected peer, network and fleet. Nothing changed.".into());
    }
    if matches!(
        peer.state,
        PeerState::Unresponsive | PeerState::Incompatible
    ) {
        return Err("SSH reached the computer, but OWC could not verify the running peer. Check owc status on that computer. Nothing changed.".into());
    }
    Ok(())
}

const INTERRUPTED: &str = "SSH interrupted. Check the peer state before making another change.";

#[cfg(all(test, unix))]
async fn lifecycle(
    command: Command,
    installation: &Installation,
    action: Action,
) -> Result<(), String> {
    lifecycle_checked(command, installation, action, async { Ok(()) })
        .await
        .map(|_| ())
}

async fn lifecycle_checked(
    command: Command,
    installation: &Installation,
    action: Action,
    before_change: impl Future<Output = Result<(), String>>,
) -> Result<Option<String>, String> {
    let mut expected = installation.clone();
    let state = &expected.peer.as_ref().ok_or(CHANGED)?.state;
    let steps: &[&str] = match (action, state) {
        (Action::Start, PeerState::Stopped) => &["start"],
        (Action::Stop, PeerState::Running) => &["stop"],
        (Action::Restart, PeerState::Running) => &["stop", "start"],
        _ => return Err(CHANGED.into()),
    };
    let mut remote = open(command, "manage", Some(&installation.data))?;
    remote.lost = INTERRUPTED;
    verify(&mut remote, installation).await?;
    before_change.await?;
    for step in steps {
        send(&mut remote, step).await?;
        if remote.line().await? != "ok" {
            return Err(INTERRUPTED.into());
        }
        expected.peer.as_mut().unwrap().state = if *step == "start" {
            PeerState::Running
        } else {
            PeerState::Stopped
        };
        verify(&mut remote, &expected).await?;
    }
    send(&mut remote, "done").await?;
    remote.finish().await?;
    Ok(remote
        .notice()
        .map(|notice| format!("On {}: {notice}", installation.ssh)))
}

#[tauri::command]
pub async fn check_member(
    state: tauri::State<'_, crate::Connections>,
    generation: u64,
    member: Member,
    destination: Target,
) -> Result<Review, String> {
    let ssh = destination.ssh.as_deref().ok_or(CHANGED)?;
    let session = state.session(generation)?;
    session
        .until_closed(
            async {
                session.member(&member).await?;
                let review = timeout(
                    Duration::from_secs(60),
                    inspect_at(remote_command(ssh)?, ssh, destination.data.as_deref()),
                )
                .await
                .map_err(|_| INTERRUPTED)??;
                target(&review.installed, &member)?;
                Ok(review)
            },
            CHANGED,
        )
        .await
}

#[tauri::command]
pub async fn change_member(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::Connections>,
    generation: u64,
    member: Member,
    installed: Installation,
    action: Action,
    recovery: bool,
) -> Result<(), String> {
    target(&installed, &member)?;
    let session = state.session(generation)?;
    let notice = session
        .until_closed(
            async {
                session.member(&member).await?;
                let command = remote_command(&installed.ssh)?;
                timeout(Duration::from_secs(300), async {
                    if action == Action::Update {
                        if state.snapshot().saved.iter().any(|c| {
                            c.target.ssh.as_ref() == Some(&installed.ssh) && c.target.data.is_some()
                        }) {
                            return Err(MANUAL.into());
                        }
                        apply_with_notice(command, &installed).await
                    } else {
                        lifecycle_checked(command, &installed, action, async {
                            if recovery {
                                session.check_recovery(&member).await
                            } else {
                                session.member(&member).await.map(|_| ())
                            }
                        })
                        .await
                    }
                })
                .await
                .map_err(|_| INTERRUPTED)?
            },
            INTERRUPTED,
        )
        .await?;
    crate::show_service_notice(Some(&app), notice);
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
