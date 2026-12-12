mod owc_command;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use owc_control::{
    Client, ClientError, StatusInfo, Value, list_networks, network_dir, resolve_data_dir,
    resolve_network, set_selected_network, validate_network_name,
};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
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
}

impl From<StatusInfo> for PeerStatus {
    fn from(info: StatusInfo) -> PeerStatus {
        PeerStatus {
            peer_id: info.peer_id,
            active_crawls: info.active_crawls,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NetworkEntry {
    name: String,
    selected: bool,
    peer: &'static str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Cell {
    Null,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Text(String),
}

const JAVASCRIPT_SAFE_INTEGER: i64 = (1 << 53) - 1;

impl From<Value> for Cell {
    fn from(value: Value) -> Cell {
        match value {
            Value::Null => Cell::Null,
            Value::Integer(number)
                if !(-JAVASCRIPT_SAFE_INTEGER..=JAVASCRIPT_SAFE_INTEGER).contains(&number) =>
            {
                Cell::Text(number.to_string())
            }
            Value::Integer(number) => Cell::Integer(number),
            Value::Float(number) if !number.is_finite() => Cell::Text(number.to_string()),
            Value::Float(number) => Cell::Float(number),
            Value::Boolean(truth) => Cell::Boolean(truth),
            Value::Text(text) => Cell::Text(text),
        }
    }
}

#[derive(Serialize, Default)]
struct Answer {
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

enum Run {
    Started(AbortHandle),
    CancelledBeforeStart,
}

#[derive(Default)]
struct RunningQueries(Mutex<HashMap<u32, Run>>);

fn selected_peer() -> Result<(String, PathBuf), String> {
    let data = resolve_data_dir(None)?;
    let network = resolve_network(&data, None)?;
    let peer_dir = network_dir(&data, &network);
    Ok((network, peer_dir))
}

async fn answer(sql: String) -> Result<Answer, String> {
    let (_, peer_dir) = selected_peer()?;
    collect(&peer_dir, sql)
        .await
        .map_err(|error| error.to_string())
}

async fn collect(peer_dir: &Path, sql: String) -> Result<Answer, ClientError> {
    let mut answer = Answer::default();
    Client::connect(peer_dir)
        .await?
        .sql(sql, |frame| {
            answer.columns = frame.columns;
            answer.rows.extend(
                frame
                    .rows
                    .into_iter()
                    .map(|row| row.into_iter().map(Cell::from).collect()),
            );
        })
        .await?;
    Ok(answer)
}

#[tauri::command]
async fn sql(running: State<'_, RunningQueries>, id: u32, sql: String) -> Result<Answer, String> {
    let task = tokio::spawn(answer(sql));
    {
        let mut runs = running.0.lock().unwrap();
        if let Some(Run::CancelledBeforeStart) = runs.remove(&id) {
            task.abort();
        } else {
            runs.insert(id, Run::Started(task.abort_handle()));
        }
    }
    let outcome = task.await;
    running.0.lock().unwrap().remove(&id);
    match outcome {
        Ok(answer) => answer,
        Err(error) if error.is_cancelled() => Err("the query was cancelled".to_owned()),
        Err(error) => Err(format!("the query stopped: {error}")),
    }
}

#[tauri::command]
fn cancel_sql(running: State<'_, RunningQueries>, id: u32) {
    let mut runs = running.0.lock().unwrap();
    match runs.remove(&id) {
        Some(Run::Started(task)) => task.abort(),
        _ => {
            runs.insert(id, Run::CancelledBeforeStart);
        }
    }
}

#[tauri::command]
async fn export_csv(app: AppHandle, name: String, contents: String) -> Result<bool, String> {
    let (chosen, choice) = oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(&name)
        .add_filter("CSV", &["csv"])
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = choice
        .await
        .map_err(|_| "the save dialog closed without an answer".to_string())?
    else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|error| error.to_string())?;
    tokio::fs::write(&path, contents)
        .await
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    Ok(true)
}

fn bundled_owc() -> Result<PathBuf, String> {
    let app = std::env::current_exe()
        .map_err(|error| format!("could not find the desktop app's own file: {error}"))?;
    Ok(app.with_file_name(format!("owc{}", std::env::consts::EXE_SUFFIX)))
}

async fn start_peer(owc: &Path, data: &Path, network: &str) -> Result<String, String> {
    let output = Command::new(owc)
        .arg("--data")
        .arg(data)
        .arg("--network")
        .arg(network)
        .args(["peer", "start"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("could not run {}: {error}", owc.display()))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if said.is_empty() {
        Err(format!("owc peer start stopped with {}", output.status))
    } else {
        Err(said)
    }
}

#[tauri::command]
async fn start(network: String) -> Result<String, String> {
    validate_network_name(&network)?;
    let data = resolve_data_dir(None)?;
    start_peer(&bundled_owc()?, &data, &network).await
}

#[tauri::command]
async fn status() -> Result<NetworkStatus, String> {
    let (network, peer_dir) = selected_peer()?;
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

async fn peer_state(peer_dir: &Path) -> &'static str {
    let reply = timeout(STATUS_TIMEOUT, async {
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
async fn networks() -> Result<Vec<NetworkEntry>, String> {
    let data = resolve_data_dir(None)?;
    let selected = resolve_network(&data, None).ok();
    let mut entries = Vec::new();
    for name in list_networks(&data)? {
        let peer = peer_state(&network_dir(&data, &name)).await;
        entries.push(NetworkEntry {
            selected: selected.as_deref() == Some(name.as_str()),
            name,
            peer,
        });
    }
    Ok(entries)
}

#[tauri::command]
fn select_network(network: String) -> Result<(), String> {
    validate_network_name(&network)?;
    set_selected_network(&resolve_data_dir(None)?, &network)
}

const MENU_EVENT: &str = "menu";
const REFRESH: &str = "refresh";

const GO_ITEMS: [(&str, &str, &str); 2] = [
    ("go-query", "Query", "CmdOrCtrl+1"),
    ("go-peer", "Peer", "CmdOrCtrl+2"),
];

fn is_app_command(id: &str) -> bool {
    id == REFRESH || GO_ITEMS.iter().any(|(item, _, _)| *item == id)
}

fn item<R: Runtime>(
    app: &AppHandle<R>,
    (id, label, accelerator): (&str, &str, &str),
) -> tauri::Result<MenuItem<R>> {
    MenuItem::with_id(app, id, label, true, Some(accelerator))
}

fn build_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let separator = || PredefinedMenuItem::separator(app);

    let file = Submenu::with_items(
        app,
        "File",
        true,
        &[&PredefinedMenuItem::close_window(app, None)?],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &separator()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let view = Submenu::with_items(
        app,
        "View",
        true,
        &[&PredefinedMenuItem::fullscreen(app, None)?],
    )?;
    let go = Submenu::new(app, "Go", true)?;
    for entry in GO_ITEMS {
        go.append(&item(app, entry)?)?;
    }
    go.append(&separator()?)?;
    go.append(&item(app, (REFRESH, "Refresh", "CmdOrCtrl+R"))?)?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
        ],
    )?;

    let menu = Menu::with_items(app, &[&file, &edit, &view, &go, &window])?;
    if cfg!(target_os = "macos") {
        let name = app.package_info().name.clone();
        let application = Submenu::with_items(
            app,
            &name,
            true,
            &[
                &PredefinedMenuItem::about(app, None, None)?,
                &separator()?,
                &MenuItem::with_id(
                    app,
                    owc_command::INSTALL_OWC,
                    owc_command::INSTALL_OWC_LABEL,
                    true,
                    None::<&str>,
                )?,
                &separator()?,
                &PredefinedMenuItem::services(app, None)?,
                &separator()?,
                &PredefinedMenuItem::hide(app, None)?,
                &PredefinedMenuItem::hide_others(app, None)?,
                &PredefinedMenuItem::show_all(app, None)?,
                &separator()?,
                &PredefinedMenuItem::quit(app, None)?,
            ],
        )?;
        menu.prepend(&application)?;
    }
    Ok(menu)
}

pub fn run() {
    tauri::Builder::default()
        .menu(build_menu)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if id == owc_command::INSTALL_OWC {
                owc_command::install(app);
            } else if is_app_command(id)
                && let Err(error) = app.emit(MENU_EVENT, id)
            {
                eprintln!("could not pass the menu command {id} to the window: {error}");
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .manage(RunningQueries::default())
        .invoke_handler(tauri::generate_handler![
            status,
            start,
            networks,
            select_network,
            sql,
            cancel_sql,
            export_csv
        ])
        .run(tauri::generate_context!())
        .expect("the desktop app failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled_owc_of_this_build() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(format!(
                "owc-{}{}",
                env!("TAURI_ENV_TARGET_TRIPLE"),
                std::env::consts::EXE_SUFFIX
            ))
    }

    #[test]
    fn start_runs_the_peer_the_app_looks_at_and_passes_on_what_owc_says() {
        let owc = bundled_owc_of_this_build();
        let data = PathBuf::from("/tmp").join(format!("owcd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let network = "other";
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (started, reached, again) = runtime.block_on(async {
            let started = start_peer(&owc, &data, network).await;
            let reached = match Client::connect(&network_dir(&data, network)).await {
                Ok(client) => client.status().await.map(|info| info.peer_id),
                Err(error) => Err(error),
            };
            let again = start_peer(&owc, &data, network).await;
            (started, reached, again)
        });
        let stopped = std::process::Command::new(&owc)
            .arg("--data")
            .arg(&data)
            .arg("--network")
            .arg(network)
            .args(["peer", "stop"])
            .status();
        let _ = std::fs::remove_dir_all(&data);
        let started = started.unwrap();
        let peer_id = reached.unwrap();
        assert!(started.contains(&peer_id), "{started}");
        assert_eq!(
            again.unwrap_err(),
            format!("owc: peer for {network} is already running")
        );
        assert!(stopped.unwrap().success());
    }
}
