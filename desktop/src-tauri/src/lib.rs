use std::time::Duration;

use owc_control::{
    Client, ClientError, StatusInfo, check_legacy_layout, network_dir, resolve_data_dir,
    resolve_network,
};
use serde::Serialize;
use tokio::time::timeout;

const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NetworkStatus {
    network: String,
    peer: Option<PeerStatus>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PeerStatus {
    peer_id: String,
    active_crawls: u32,
    reach: Option<String>,
    connected_peers: Option<u32>,
    listen_addresses: Vec<String>,
}

impl From<StatusInfo> for PeerStatus {
    fn from(info: StatusInfo) -> PeerStatus {
        PeerStatus {
            peer_id: info.peer_id,
            active_crawls: info.active_crawls,
            reach: info.reach,
            connected_peers: info.connected_peers,
            listen_addresses: info.listen_addresses.unwrap_or_default(),
        }
    }
}

#[tauri::command]
async fn status() -> Result<NetworkStatus, String> {
    let data = resolve_data_dir(None)?;
    check_legacy_layout(&data)?;
    let network = resolve_network(&data, None)?;
    let peer_dir = network_dir(&data, &network);
    let reply = timeout(STATUS_TIMEOUT, async {
        Client::connect(&peer_dir).await?.status().await
    })
    .await
    .map_err(|_| format!("the peer of {network} did not answer"))?;
    match reply {
        Ok(info) => Ok(NetworkStatus {
            network,
            peer: Some(info.into()),
        }),
        Err(ClientError::NotRunning(_)) => Ok(NetworkStatus {
            network,
            peer: None,
        }),
        Err(error) => Err(error.to_string()),
    }
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![status])
        .run(tauri::generate_context!())
        .expect("the desktop app failed to start");
}
