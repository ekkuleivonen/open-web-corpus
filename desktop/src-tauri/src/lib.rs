mod connection;
#[cfg(target_os = "macos")]
mod menu_bar;
mod owc_command;
mod reads;
mod setup;
mod ssh;

use connection::{Connection, Connections, Session};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use owc_control::{Client, ClientError, StatusInfo, Value, resolve_data_dir};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NetworkStatus {
    generation: u64,
    ssh: Option<String>,
    confirm: Option<Connection>,
    network: String,
    peer: Option<PeerStatus>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PeerStatus {
    network_id: String,
    fleet_id: String,
    fleet_ids: std::collections::BTreeMap<String, String>,
    removed: Vec<String>,
    contribution: owc_control::Contribution,
    neighbours: std::collections::BTreeMap<String, Option<owc_control::Contribution>>,
    peer_id: String,
    active_crawls: u32,
}

impl From<StatusInfo> for PeerStatus {
    fn from(info: StatusInfo) -> PeerStatus {
        PeerStatus {
            network_id: info.network_id,
            fleet_id: info.fleet_id,
            fleet_ids: info.fleet_ids,
            removed: info.removed,
            contribution: info.contribution,
            neighbours: info.neighbours,
            peer_id: info.peer_id,
            active_crawls: info.active_crawls,
        }
    }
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
#[serde(rename_all = "camelCase")]
struct Answer {
    incomplete_summaries: bool,
    indexing_uncertain: bool,
    coverage: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

enum Run {
    Started(AbortHandle),
    CancelledBeforeStart,
}

#[derive(Default)]
struct RunningQueries(Mutex<HashMap<(u64, u32), Run>>);

async fn answer(
    session: Session,
    sql: String,
    network_id: Option<String>,
) -> Result<Answer, String> {
    session
        .call(false, network_id.as_deref(), |client| collect(client, sql))
        .await
}

async fn collect(client: Client, sql: String) -> Result<Answer, ClientError> {
    let mut answer = Answer::default();
    let status = client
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
    answer.incomplete_summaries = matches!(status, owc_control::QueryStatus::Summaries(true));
    answer.indexing_uncertain = match status {
        owc_control::QueryStatus::Local(pending) => pending != Some(false),
        owc_control::QueryStatus::Shared(c) => c.ready < c.archived || c.pending_outside > 0,
        owc_control::QueryStatus::Holders {
            captures,
            answered,
            expected,
            ..
        } => answered < expected || captures.ready < captures.archived,
        owc_control::QueryStatus::Summaries(_) => false,
    };
    answer.coverage = status.to_string();
    Ok(answer)
}

#[tauri::command]
async fn sql(
    state: State<'_, Connections>,
    generation: u64,
    running: State<'_, RunningQueries>,
    id: u32,
    sql: String,
    network_id: Option<String>,
) -> Result<Answer, String> {
    let task = tokio::spawn(answer(state.session(generation)?, sql, network_id));
    {
        let mut runs = running.0.lock().unwrap();
        if let Some(Run::CancelledBeforeStart) = runs.remove(&(generation, id)) {
            task.abort();
        } else {
            runs.insert((generation, id), Run::Started(task.abort_handle()));
        }
    }
    let outcome = task.await;
    running.0.lock().unwrap().remove(&(generation, id));
    match outcome {
        Ok(answer) => answer,
        Err(error) if error.is_cancelled() => Err("the query was cancelled".to_owned()),
        Err(error) => Err(format!("the query stopped: {error}")),
    }
}

#[tauri::command]
fn cancel_sql(generation: u64, running: State<'_, RunningQueries>, id: u32) {
    let mut runs = running.0.lock().unwrap();
    match runs.remove(&(generation, id)) {
        Some(Run::Started(task)) => task.abort(),
        _ => {
            runs.insert((generation, id), Run::CancelledBeforeStart);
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

#[cfg(not(test))]
fn bundled_owc() -> Result<PathBuf, String> {
    let app = std::env::current_exe()
        .map_err(|error| format!("could not find the desktop app's own file: {error}"))?;
    Ok(app.with_file_name(format!("owc{}", std::env::consts::EXE_SUFFIX)))
}

#[cfg(test)]
fn bundled_owc() -> Result<PathBuf, String> {
    Ok(tests::bundled_owc_of_this_build())
}

async fn start_peer(owc: &Path, data: &Path) -> Result<String, String> {
    let output = Command::new(owc)
        .kill_on_drop(true)
        .arg("--data")
        .arg(data)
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
async fn status(state: State<'_, Connections>) -> Result<NetworkStatus, String> {
    state.active()?.status().await
}

#[tauri::command]
async fn contribution_reports(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
) -> Result<owc_control::reports::NetworkView, String> {
    state
        .session(generation)?
        .call(false, Some(&network_id), Client::reports)
        .await
}

#[derive(Default)]
struct RunningCrawls(Mutex<HashMap<(u64, String), oneshot::Sender<()>>>);

impl RunningCrawls {
    async fn request(
        &self,
        session: Session,
        network_id: &str,
        id: String,
        args: owc_control::CrawlArgs,
    ) -> Result<(), String> {
        let key = (session.generation(), id);
        let (send, receive) = oneshot::channel();
        {
            let mut runs = self.0.lock().unwrap();
            if runs.contains_key(&key) {
                return Err("This request is already running.".into());
            }
            runs.insert(key.clone(), send);
        }
        let result = session
            .call(true, Some(network_id), |client| {
                client.crawls_until(vec![args], |_| {}, |_| {}, async move {
                    receive.await.map_err(std::io::Error::other)
                })
            })
            .await;
        self.0.lock().unwrap().remove(&key);
        result
    }

    fn cancel(&self, generation: u64, id: String) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .remove(&(generation, id))
            .and_then(|sender| sender.send(()).ok())
            .ok_or_else(|| "This crawl request is no longer connected.".into())
    }
}

#[derive(serde::Deserialize)]
struct NewCrawl {
    pattern: String,
    from: Option<String>,
    limit: Option<u64>,
}

#[tauri::command]
async fn crawl(
    state: State<'_, Connections>,
    running: State<'_, RunningCrawls>,
    generation: u64,
    network_id: String,
    id: String,
    request: NewCrawl,
) -> Result<(), String> {
    running
        .request(
            state.session(generation)?,
            &network_id,
            id,
            owc_control::CrawlArgs {
                pattern: request.pattern,
                from: request.from,
                limit: request.limit,
            },
        )
        .await
}

#[tauri::command]
fn cancel_crawl(
    state: State<'_, Connections>,
    running: State<'_, RunningCrawls>,
    generation: u64,
    id: String,
) -> Result<(), String> {
    state.session(generation)?;
    running.cancel(generation, id)
}

#[derive(Debug, Serialize)]
struct LogEntry {
    id: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

async fn recent_logs(session: &Session) -> Result<Vec<LogEntry>, String> {
    let logs = session
        .call(false, None, |client| {
            client.logs(owc_control::MAX_LOG_ENTRIES)
        })
        .await?;
    logs.entries
        .into_iter()
        .map(|entry| {
            Ok(LogEntry {
                id: entry.id,
                fields: serde_json::from_str(&entry.line)
                    .map_err(|_| "The peer sent an unreadable log entry.")?,
            })
        })
        .collect()
}

#[tauri::command]
async fn logs(state: State<'_, Connections>, generation: u64) -> Result<Vec<LogEntry>, String> {
    recent_logs(&state.session(generation)?).await
}

const MENU_EVENT: &str = "menu";
const NEW_CRAWL: &str = "new-crawl";
const REFRESH: &str = "refresh";

const GO_ITEMS: [(&str, &str, &str); 6] = [
    ("go-network", "Network", "CmdOrCtrl+6"),
    ("go-explore", "Explore", "CmdOrCtrl+5"),
    ("go-query", "Query", "CmdOrCtrl+1"),
    ("go-crawls", "Crawls", "CmdOrCtrl+2"),
    ("go-peer", "My fleet", "CmdOrCtrl+3"),
    ("go-logs", "Logs", "CmdOrCtrl+4"),
];

fn is_app_command(id: &str) -> bool {
    id == NEW_CRAWL || id == REFRESH || GO_ITEMS.iter().any(|(item, _, _)| *item == id)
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
        &[
            &item(app, (NEW_CRAWL, "New Crawl Request…", "CmdOrCtrl+N"))?,
            &separator()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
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
        .setup(|app| {
            app.manage(Connections::load(
                app.path().app_config_dir()?.join("computers.json"),
                resolve_data_dir(None)?,
            )?);
            #[cfg(target_os = "macos")]
            menu_bar::setup(app.handle())?;
            Ok(())
        })
        .menu(build_menu)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            #[cfg(target_os = "macos")]
            match id {
                "owc-open" => {
                    if let Err(error) = menu_bar::open(app) {
                        eprintln!("Could not open window: {error}");
                    }
                    return;
                }
                "owc-quit" => return app.exit(0),
                _ => {}
            }
            if id == owc_command::INSTALL_OWC {
                owc_command::install(app);
            } else if (is_app_command(id) || id.starts_with("tray:"))
                && let Err(error) = app.emit(MENU_EVENT, id)
            {
                eprintln!("could not pass the menu command {id} to the window: {error}");
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .manage(RunningQueries::default())
        .manage(RunningCrawls::default())
        .invoke_handler(tauri::generate_handler![
            #[cfg(target_os = "macos")]
            menu_bar::update_menu_bar,
            connection::saved_connections,
            connection::select_connection,
            connection::confirm_connection,
            crawl,
            cancel_crawl,
            logs,
            status,
            contribution_reports,
            connection::peer_action,
            connection::local::choose_setup_file,
            connection::local::review_setup,
            connection::local::finish_setup,
            connection::local::network_invitation,
            connection::local::save_private_file,
            sql,
            cancel_sql,
            export_csv,
            reads::discover,
            connection::fleet::fleet_peer,
            connection::fleet::add_computer,
            setup::update::check_member,
            setup::update::change_member,
            setup::check_remote,
            setup::prepare_remote,
            setup::update::inspect_update,
            setup::update::update_remote,
            connection::save_connection,
            connection::forget_connection,
        ])
        .build(tauri::generate_context!())
        .expect("the desktop app failed to start")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            match &event {
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } if label == "main" => {
                    if let Some(window) = app.get_webview_window(label)
                        && window.hide().is_ok()
                    {
                        api.prevent_close();
                    }
                }
                tauri::RunEvent::Reopen { .. } => {
                    if let Err(error) = menu_bar::open(app) {
                        eprintln!("Could not reopen window: {error}");
                    }
                }
                _ => {}
            }
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<Connections>().shutdown();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn bundled_owc_of_this_build() -> PathBuf {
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
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let data = folder.path();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (started, reached, again) = runtime.block_on(async {
            assert!(start_peer(&owc, data).await.is_err());
            assert!(!owc_control::peer_dir(data).exists());
            assert!(
                Command::new(&owc)
                    .arg("--data")
                    .arg(data)
                    .args(["network", "create", "--yes", "--no-start"])
                    .output()
                    .await
                    .unwrap()
                    .status
                    .success()
            );
            let started = start_peer(&owc, data).await;
            let reached = match Client::connect(&owc_control::peer_dir(data)).await {
                Ok(client) => client.status().await.map(|info| info.peer_id),
                Err(error) => Err(error),
            };
            let again = start_peer(&owc, data).await;
            (started, reached, again)
        });
        let stopped = std::process::Command::new(&owc)
            .arg("--data")
            .arg(data)
            .args(["peer", "stop"])
            .status();
        let started = started.unwrap();
        let peer_id = reached.unwrap();
        assert!(started.contains(&peer_id), "{started}");
        assert!(again.unwrap_err().contains("is already running"));
        assert!(stopped.unwrap().success());
    }
}
