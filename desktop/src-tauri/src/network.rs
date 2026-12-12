use std::path::Path;
use std::time::Duration;

use owc_control::{
    Client, ClientError, NetworkRecordView, check_legacy_layout, format_editable_settings,
    list_networks, network_dir, parse_settings_overrides, resolve_data_dir, selected_network,
    set_selected_network, settings_diff,
};
use serde::Serialize;
use tokio::time::timeout;

use crate::selected_peer;

const PEER_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkEntry {
    name: String,
    selected: bool,
    peer: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRequest {
    member_id: String,
    asked_at_millis: i64,
    note: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkRecord {
    version: u64,
    text: String,
    signed_by: String,
    owners: Vec<String>,
    admins: Vec<String>,
}

impl From<NetworkRecordView> for NetworkRecord {
    fn from(record: NetworkRecordView) -> NetworkRecord {
        NetworkRecord {
            version: record.version,
            text: format_editable_settings(&record),
            signed_by: record.signed_by,
            owners: record.owners,
            admins: record.admins,
        }
    }
}

async fn peer() -> Result<Client, String> {
    let (_, peer_dir) = selected_peer()?;
    Client::connect(&peer_dir)
        .await
        .map_err(|error| error.to_string())
}

async fn peer_state(peer_dir: &Path) -> &'static str {
    let reply = timeout(PEER_CHECK_TIMEOUT, async {
        Client::connect(peer_dir).await?.status().await
    })
    .await;
    match reply {
        Ok(Ok(_)) => "running",
        Ok(Err(ClientError::NotRunning(_))) => "stopped",
        _ => "unresponsive",
    }
}

#[tauri::command]
pub async fn networks() -> Result<Vec<NetworkEntry>, String> {
    let data = resolve_data_dir(None)?;
    check_legacy_layout(&data)?;
    let selected = selected_network(&data)?;
    let mut names = list_networks(&data)?;
    if !names.contains(&selected) {
        names.push(selected.clone());
    }
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        entries.push(NetworkEntry {
            peer: peer_state(&network_dir(&data, &name)).await,
            selected: name == selected,
            name,
        });
    }
    Ok(entries)
}

#[tauri::command]
pub fn select_network(name: String) -> Result<(), String> {
    let data = resolve_data_dir(None)?;
    set_selected_network(&data, &name)
}

#[tauri::command]
pub async fn access_requests() -> Result<Vec<AccessRequest>, String> {
    let requests = peer()
        .await?
        .member_requests()
        .await
        .map_err(|error| error.to_string())?;
    Ok(requests
        .into_iter()
        .map(|request| AccessRequest {
            member_id: request.member_id,
            asked_at_millis: request.requested_at,
            note: request.note,
        })
        .collect())
}

#[tauri::command]
pub async fn approve(member_id: String) -> Result<(), String> {
    peer()
        .await?
        .member_approve(member_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn remove_member(member_id: String) -> Result<(), String> {
    peer()
        .await?
        .member_remove(member_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn network_record() -> Result<NetworkRecord, String> {
    let record = peer()
        .await?
        .network_show()
        .await
        .map_err(|error| error.to_string())?;
    Ok(record.into())
}

#[tauri::command]
pub async fn publish_network_record(
    base_version: u64,
    text: String,
) -> Result<NetworkRecord, String> {
    let current = peer()
        .await?
        .network_show()
        .await
        .map_err(|error| error.to_string())?;
    if current.version != base_version {
        return Err(format!(
            "Version {} was published while you edited. Reload it and make your change again.",
            current.version
        ));
    }
    let settings = parse_settings_overrides(&current, &text)?;
    if settings_diff(&current, &settings).is_empty() {
        return Err("The edit changes no setting.".to_owned());
    }
    let published = peer()
        .await?
        .network_edit(settings)
        .await
        .map_err(|error| error.to_string())?;
    Ok(published.into())
}

#[tauri::command]
pub async fn make_admin(member_id: String) -> Result<NetworkRecord, String> {
    let record = peer()
        .await?
        .member_make_admin(member_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(record.into())
}

#[tauri::command]
pub async fn remove_admin(member_id: String) -> Result<NetworkRecord, String> {
    let record = peer()
        .await?
        .member_remove_admin(member_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(record.into())
}

#[tauri::command]
pub async fn make_owner(member_id: String) -> Result<NetworkRecord, String> {
    let record = peer()
        .await?
        .member_make_owner(member_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(record.into())
}

#[tauri::command]
pub async fn step_down() -> Result<NetworkRecord, String> {
    let record = peer()
        .await?
        .member_step_down()
        .await
        .map_err(|error| error.to_string())?;
    Ok(record.into())
}
