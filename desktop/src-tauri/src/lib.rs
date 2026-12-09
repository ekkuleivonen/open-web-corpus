use std::time::Duration;

use owc_control::{
    Client, ClientError, StatusInfo, check_legacy_layout, network_dir, resolve_data_dir,
    resolve_network,
};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Runtime};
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
async fn write_text_file(path: String, contents: String) -> Result<(), String> {
    tokio::fs::write(&path, contents)
        .await
        .map_err(|error| format!("could not write {path}: {error}"))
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

const MENU_EVENT: &str = "menu";

const GO_ITEMS: [(&str, &str, &str); 3] = [
    ("go-query", "Query", "CmdOrCtrl+1"),
    ("go-crawls", "Crawls", "CmdOrCtrl+2"),
    ("go-peers", "Peers", "CmdOrCtrl+3"),
];

const ADMIN_ITEMS: [(&str, &str, &str); 4] = [
    ("go-requests", "Access Requests", "CmdOrCtrl+4"),
    ("go-removals", "Content Removals", "CmdOrCtrl+5"),
    ("go-members", "Members", "CmdOrCtrl+6"),
    ("go-record", "Network Record", "CmdOrCtrl+7"),
];

fn build_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let menu = Menu::default(app)?;
    let submenus: Vec<Submenu<R>> = menu
        .items()?
        .into_iter()
        .filter_map(|item| match item {
            MenuItemKind::Submenu(submenu) => Some(submenu),
            _ => None,
        })
        .collect();
    let titled = |title: &str| {
        submenus
            .iter()
            .find(|submenu| submenu.text().is_ok_and(|text| text == title))
    };

    let new_crawl = MenuItem::with_id(
        app,
        "new-crawl",
        "New Crawl Request…",
        true,
        Some("CmdOrCtrl+N"),
    )?;
    if let Some(file) = titled("File") {
        file.insert(&new_crawl, 0)?;
        file.insert(&PredefinedMenuItem::separator(app)?, 1)?;
    }

    let go = Submenu::new(app, "Go", true)?;
    for (id, label, accelerator) in GO_ITEMS {
        go.append(&MenuItem::with_id(app, id, label, true, Some(accelerator))?)?;
    }
    go.append(&PredefinedMenuItem::separator(app)?)?;
    for (id, label, accelerator) in ADMIN_ITEMS {
        go.append(&MenuItem::with_id(app, id, label, true, Some(accelerator))?)?;
    }
    go.append(&PredefinedMenuItem::separator(app)?)?;
    go.append(&MenuItem::with_id(
        app,
        "refresh",
        "Refresh",
        true,
        Some("CmdOrCtrl+R"),
    )?)?;
    let window_position = submenus
        .iter()
        .position(|submenu| submenu.text().is_ok_and(|text| text == "Window"));
    match window_position {
        Some(position) => menu.insert(&go, position)?,
        None => menu.append(&go)?,
    }
    Ok(menu)
}

pub fn run() {
    tauri::Builder::default()
        .menu(build_menu)
        .on_menu_event(|app, event| {
            let _ = app.emit(MENU_EVENT, event.id().as_ref());
        })
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![status, write_text_file])
        .run(tauri::generate_context!())
        .expect("the desktop app failed to start");
}
