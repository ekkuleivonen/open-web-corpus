use super::{CHANGED, Connections, Session, UNKNOWN};
use owc_control::{
    Client,
    fleet::{Operation, Reply},
    remote::Request,
};
use serde::Deserialize;
use std::{process::Stdio, time::Duration};
use tauri::State;
use tokio::{process::Command, time::timeout};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub network_id: String,
    pub fleet_id: String,
    pub peer_id: String,
}

impl Session {
    pub async fn member(&self, member: &Member) -> Result<Client, String> {
        let (client, info, _) = self.inspect(true).await?.ok_or(CHANGED)?;
        if info.network_id != member.network_id
            || info.fleet_id != member.fleet_id
            || info.fleet_ids.get(&member.peer_id) != Some(&info.fleet_id)
            || info.removed.contains(&member.peer_id)
            || info.removed.contains(&info.peer_id)
        {
            return Err("Not a current member of this fleet.".into());
        }
        Ok(client)
    }

    pub async fn fleet(&self, member: &Member, operation: Operation) -> Result<Reply, String> {
        let inspect = operation == Operation::Inspect;
        let lost = if inspect { CHANGED } else { UNKNOWN };
        self.until_closed(
            async {
                let client = self.member(member).await?;
                let reply = timeout(
                    Duration::from_secs(8),
                    client.fleet(member.peer_id.clone(), operation),
                )
                .await
                .map_err(|_| {
                    if inspect {
                        "The connected peer didn’t reply in time."
                    } else {
                        UNKNOWN
                    }
                })?
                .map_err(|_| lost)?;
                if let Reply::Details(info) = &reply
                    && info.peer_id != member.peer_id
                {
                    return Err(CHANGED.into());
                }
                Ok(reply)
            },
            lost,
        )
        .await
    }

    pub async fn check_recovery(&self, member: &Member) -> Result<(), String> {
        if self.fleet(member, Operation::Inspect).await? != Reply::Unreachable {
            return Err("Reachability changed. No SSH action was taken.".into());
        }
        Ok(())
    }

    async fn add(&self, request: Request) -> Result<Option<String>, String> {
        self.local_folder()?;
        let saved = self.0.saved.as_ref().ok_or(CHANGED)?;
        let output = Command::new(crate::bundled_owc()?)
            .kill_on_drop(true)
            .arg("--data")
            .arg(&self.0.local_data)
            .args([
                "fleet",
                "add",
                &request.computer.ssh,
                "--expected-peer",
                &saved.peer_id,
                "--reviewed",
            ])
            .arg(serde_json::to_string(&request.computer).map_err(|_| CHANGED)?)
            .args(request.limits.arguments())
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|_| UNKNOWN)?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(if message.trim().is_empty() {
                UNKNOWN.into()
            } else {
                message.trim().into()
            });
        }
        let id = String::from_utf8(output.stdout).map_err(|_| UNKNOWN)?;
        match id.trim() {
            "" if !request.computer.installed => Ok(None),
            id if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                Ok(Some(id.into()))
            }
            _ => Err(UNKNOWN.into()),
        }
    }
}

#[tauri::command]
pub async fn fleet_peer(
    state: State<'_, Connections>,
    generation: u64,
    member: Member,
    operation: Operation,
) -> Result<Reply, String> {
    state.session(generation)?.fleet(&member, operation).await
}

#[tauri::command]
pub async fn add_computer(
    state: State<'_, Connections>,
    generation: u64,
    request: Request,
) -> Result<Option<String>, String> {
    let session = state.session(generation)?;
    if state
        .snapshot()
        .saved
        .iter()
        .any(|c| c.target.ssh.as_ref() == Some(&request.computer.ssh))
    {
        return Err("Check the saved connection first. Setup cannot replace it.".into());
    }
    session.until_closed(session.add(request), UNKNOWN).await
}
