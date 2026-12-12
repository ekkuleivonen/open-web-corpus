use crate::connection::Connections;
use owc_control::{
    Client, NetworkRecordView, format_editable_settings, parse_settings_overrides, settings_diff,
};
use serde::Serialize;
use tauri::State;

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

#[tauri::command]
pub async fn access_requests(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<Vec<AccessRequest>, String> {
    let requests = state
        .session(generation)?
        .call(false, Client::member_requests)
        .await?;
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
pub async fn network_record(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<NetworkRecord, String> {
    state
        .session(generation)?
        .call(false, Client::network_show)
        .await
        .map(Into::into)
}

#[tauri::command]
pub async fn publish_network_record(
    state: State<'_, Connections>,
    generation: u64,
    base_version: u64,
    text: String,
) -> Result<NetworkRecord, String> {
    let session = state.session(generation)?;
    let current = session.call(false, Client::network_show).await?;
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
    session
        .call(true, |client| client.network_edit(settings))
        .await
        .map(Into::into)
}

#[tauri::command]
pub async fn approve(
    state: State<'_, Connections>,
    generation: u64,
    member_id: String,
) -> Result<(), String> {
    state
        .session(generation)?
        .call(true, |client| client.member_approve(member_id))
        .await
}

#[tauri::command]
pub async fn remove_member(
    state: State<'_, Connections>,
    generation: u64,
    member_id: String,
) -> Result<(), String> {
    state
        .session(generation)?
        .call(true, |client| client.member_remove(member_id))
        .await
}

#[tauri::command]
pub async fn make_admin(
    state: State<'_, Connections>,
    generation: u64,
    member_id: String,
) -> Result<NetworkRecord, String> {
    state
        .session(generation)?
        .call(true, |client| client.member_make_admin(member_id))
        .await
        .map(Into::into)
}

#[tauri::command]
pub async fn remove_admin(
    state: State<'_, Connections>,
    generation: u64,
    member_id: String,
) -> Result<NetworkRecord, String> {
    state
        .session(generation)?
        .call(true, |client| client.member_remove_admin(member_id))
        .await
        .map(Into::into)
}

#[tauri::command]
pub async fn make_owner(
    state: State<'_, Connections>,
    generation: u64,
    member_id: String,
) -> Result<NetworkRecord, String> {
    state
        .session(generation)?
        .call(true, |client| client.member_make_owner(member_id))
        .await
        .map(Into::into)
}

#[tauri::command]
pub async fn step_down(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<NetworkRecord, String> {
    state
        .session(generation)?
        .call(true, |client| client.member_step_down())
        .await
        .map(Into::into)
}
