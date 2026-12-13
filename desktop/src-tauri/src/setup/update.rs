use super::{Peer, PeerState, Remote, quote, reads, remote_command, with_installer};
use owc_control::PROTOCOL_VERSION;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub(super) const MANUAL: &str = "Cannot safely check this installation. On the remote computer, check owc status and stop the peer before updating manually.";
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
    version: String,
    protocol: Option<u32>,
    peer: Option<Peer>,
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
            .is_some_and(|n| n.state == PeerState::Unresponsive)
        {
            return Err(format!("A peer is not answering. {MANUAL}"));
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

fn open(command: Command, action: &str) -> Result<Remote, String> {
    let body = with_installer(include_str!("update.sh"));
    let mut remote = Remote::spawn(
        command,
        format!("exec sh -c {} update {action}", quote(&body)),
    )?;
    remote.lost = LOST;
    Ok(remote)
}

async fn inventory(remote: &mut Remote, ssh: &str) -> Result<Installation, String> {
    let header = remote.line().await?;
    let fields: Vec<_> = header.split('\t').collect();
    let [user, home, release] = fields.as_slice() else {
        return Err(MANUAL.into());
    };
    let version = release.strip_prefix("owc ").ok_or(MANUAL)?;
    let status = reads::status(remote.line().await?.as_bytes()).map_err(|_| MANUAL)?;
    if !home.starts_with('/') || home.chars().any(char::is_control) || user.is_empty() {
        return Err(MANUAL.into());
    }
    Ok(Installation {
        ssh: ssh.into(),
        user: user.to_string(),
        home: home.to_string(),
        version: version.into(),
        protocol: status.control_protocol,
        peer: status.peer,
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
        .map_err(|_| LOST.into())
}

async fn verify(remote: &mut Remote, expected: &Installation) -> Result<(), String> {
    if inventory(remote, &expected.ssh).await? != *expected {
        return Err(CHANGED.into());
    }
    Ok(())
}

async fn inspect(command: Command, ssh: &str) -> Result<Review, String> {
    let mut remote = open(command, "inspect")?;
    let installed = inventory(&mut remote, ssh).await?;
    remote.finish().await?;
    Ok(installed.review())
}

async fn apply(command: Command, confirmed: &Installation) -> Result<(), String> {
    let mut remote = open(command, "apply")?;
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
        && peer.state == PeerState::Unresponsive
    {
        peer.state = PeerState::Running;
    }
    if staged != upgraded {
        return Err("The download does not match the app’s release, protocol or peer identity. No peer stopped.".into());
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
    remote.finish().await
}

#[tauri::command]
pub async fn inspect_update(ssh: String) -> Result<Review, String> {
    timeout(
        Duration::from_secs(60),
        inspect(remote_command(&ssh)?, &ssh),
    )
    .await
    .map_err(|_| LOST)?
}

#[tauri::command]
pub async fn update_remote(
    state: tauri::State<'_, crate::Connections>,
    generation: u64,
    installed: Installation,
) -> Result<(), String> {
    state.check_update(generation, &installed.ssh)?;
    timeout(
        Duration::from_secs(300),
        apply(remote_command(&installed.ssh)?, &installed),
    )
    .await
    .map_err(|_| LOST)?
}

#[cfg(test)]
mod tests;
