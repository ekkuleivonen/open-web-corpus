use crate::{
    Connection,
    connection::{Connections, Target},
    reads::{Peer, PeerState},
    ssh::remote_command,
};
use owc_control::remote::{self, Check, INVALID, LOST, Remote, Request};
use std::time::Duration;
use tokio::{process::Command, time::timeout};

pub mod update;

#[tauri::command]
pub async fn check_remote(ssh: String) -> Result<Check, String> {
    remote::check_remote(ssh).await
}

async fn prepare(command: Command, r: &Request) -> Result<Option<Connection>, String> {
    owc_control::check_network_name(&r.name)?;
    let ssh = r.computer.ssh.clone();
    let Some(mut remote) = Remote::prepare(command, r, false).await? else {
        return Ok(None);
    };
    remote.proceed().await?;
    let entry = remote.peer().await?.ok_or(INVALID)?;
    if !matches!(entry.state, PeerState::Stopped) || entry.name.as_ref() != Some(&r.name) {
        return Err("Could not verify the new stopped peer.".into());
    }
    remote.proceed().await?;
    if remote.peer().await?.as_ref() != Some(&entry) {
        return Err("The peer ID changed during setup.".into());
    }
    remote.finish().await?;
    Ok(Some(Connection {
        target: Target {
            ssh: Some(ssh),
            data: None,
        },
        peer_id: entry.peer_id,
    }))
}

#[tauri::command]
pub async fn prepare_remote(
    state: tauri::State<'_, Connections>,
    generation: u64,
    request: Request,
) -> Result<Option<Connection>, String> {
    let choices = state.snapshot();
    if choices.generation != generation || choices.selected.is_some() {
        return Err("The connection changed.".into());
    }
    if choices
        .saved
        .iter()
        .any(|c| c.target.ssh.as_ref() == Some(&request.computer.ssh) && c.target.data.is_none())
    {
        return Err("Check the saved connection first. Setup cannot replace it.".into());
    }
    timeout(
        Duration::from_secs(300),
        prepare(remote_command(&request.computer.ssh)?, &request),
    )
    .await
    .map_err(|_| LOST)?
}

#[cfg(test)]
mod tests;
