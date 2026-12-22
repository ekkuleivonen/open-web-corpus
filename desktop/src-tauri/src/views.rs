use crate::Connections;
use owc_control::{Client, DeleteViewRequest, SaveViewRequest, ViewInfo};
use tauri::State;

#[tauri::command]
pub async fn list_views(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
) -> Result<Vec<ViewInfo>, String> {
    state
        .session(generation)?
        .call(false, Some(&network_id), Client::list_views)
        .await
}

#[tauri::command]
pub async fn save_view(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
    request: SaveViewRequest,
) -> Result<ViewInfo, String> {
    state
        .session(generation)?
        .call(true, Some(&network_id), |client| client.save_view(request))
        .await
}

#[tauri::command]
pub async fn delete_view(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
    request: DeleteViewRequest,
) -> Result<Vec<String>, String> {
    state
        .session(generation)?
        .call(true, Some(&network_id), |client| {
            client.delete_view(request)
        })
        .await
}
