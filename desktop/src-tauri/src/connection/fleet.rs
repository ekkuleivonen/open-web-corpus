use super::{CHANGED, Connections, Session, UNKNOWN};
use owc_control::{
    Client,
    fleet::{Operation, Reply},
};
use serde::Deserialize;
use std::time::Duration;
use tauri::State;
use tokio::time::timeout;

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
