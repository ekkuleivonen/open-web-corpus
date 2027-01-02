mod agent;
mod computers;
mod connection;
mod crawls;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod menu_bar;
mod owc_command;
mod reads;
mod setup;
mod sign_in;
mod ssh;
mod update;
mod views;

use connection::{Connection, Connections, Session};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use owc_control::{Client, ClientError, StatusInfo, Value, resolve_data_dir};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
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
    board_peers: u32,
    waiting: Option<&'static str>,
    browser: Option<owc_control::BrowserCheck>,
    lock: Option<owc_control::PeerLock>,
    fetch_memory: Option<owc_control::FetchMemory>,
    software_version: Option<String>,
    solo: bool,
    can_rename: bool,
    moving: Option<owc_control::MoveStatus>,
}

impl From<StatusInfo> for PeerStatus {
    fn from(info: StatusInfo) -> PeerStatus {
        let solo = info.is_solo();
        let waiting = info.waiting();
        let lock = info.effective_lock();
        PeerStatus {
            network_id: info.network_id,
            fleet_id: info.fleet_id,
            fleet_ids: info.fleet_ids,
            removed: info.removed,
            contribution: info.contribution,
            neighbours: info.neighbours,
            peer_id: info.peer_id,
            active_crawls: info.active_crawls,
            board_peers: info.board_peers,
            waiting,
            browser: info.browser,
            lock,
            fetch_memory: info.fetch_memory,
            software_version: info.software_version,
            solo,
            can_rename: info.can_rename,
            moving: info.moving,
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
    indexing_uncertain: bool,
    coverage: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OmniboxReply {
    mode: owc_control::QueryMode,
    target_url: Option<String>,
    results: Vec<owc_control::QueryHit>,
    coverage: String,
    indexing_uncertain: bool,
    answered: u64,
    expected: u64,
    missing: Vec<String>,
    captures_ready: u64,
    captures_archived: u64,
}

impl From<owc_control::QueryReply> for OmniboxReply {
    fn from(reply: owc_control::QueryReply) -> Self {
        let coverage = reply.status.to_string();
        let indexing_uncertain = !reply.status.is_complete();
        let (answered, expected, missing, captures_ready, captures_archived) = match reply.status {
            owc_control::QueryStatus::Local => (0, 0, Vec::new(), 0, 0),
            owc_control::QueryStatus::Holders {
                answered,
                expected,
                missing,
                captures,
                ..
            } => (
                answered,
                expected,
                missing,
                captures.ready,
                captures.archived,
            ),
        };
        Self {
            mode: reply.mode,
            target_url: reply.target_url,
            results: reply.results,
            coverage,
            indexing_uncertain,
            answered,
            expected,
            missing,
            captures_ready,
            captures_archived,
        }
    }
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
    answer.indexing_uncertain = !status.is_complete();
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

async fn run_omnibox_query(
    session: Session,
    input: String,
    limit: Option<u32>,
    network_id: Option<String>,
) -> Result<OmniboxReply, String> {
    let reply = session
        .call(false, network_id.as_deref(), |client| {
            client.query(input, limit)
        })
        .await?;
    Ok(OmniboxReply::from(reply))
}

#[tauri::command]
async fn query(
    state: State<'_, Connections>,
    generation: u64,
    running: State<'_, RunningQueries>,
    id: u32,
    input: String,
    limit: Option<u32>,
    network_id: Option<String>,
) -> Result<OmniboxReply, String> {
    let task = tokio::spawn(run_omnibox_query(
        state.session(generation)?,
        input,
        limit,
        network_id,
    ));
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
        Ok(reply) => reply,
        Err(error) if error.is_cancelled() => Err("the query was cancelled".to_owned()),
        Err(error) => Err(format!("the query stopped: {error}")),
    }
}

#[tauri::command]
fn cancel_query(generation: u64, running: State<'_, RunningQueries>, id: u32) {
    cancel_sql(generation, running, id);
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

#[cfg(windows)]
pub(crate) fn owc_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(not(windows))]
pub(crate) fn owc_command(program: &Path) -> Command {
    Command::new(program)
}

async fn install_browser(data: PathBuf) {
    let installed = match bundled_owc() {
        Ok(owc) => owc_command(&owc)
            .kill_on_drop(true)
            .arg("--data")
            .arg(&data)
            .args(["browser", "install"])
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error),
    };
    match installed {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "could not install the browser yet: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) => eprintln!("could not install the browser yet: {error}"),
    }
}

pub(crate) fn show_service_notice(app: Option<&AppHandle>, notice: Option<String>) {
    let Some(notice) = notice else {
        return;
    };
    eprintln!("{notice}");
    if let Some(app) = app {
        app.dialog()
            .message(notice)
            .title("Startup after reboot")
            .kind(MessageDialogKind::Warning)
            .show(|_| {});
    }
}

pub(crate) async fn show_service_notice_and_wait(app: &AppHandle, notice: Option<String>) {
    let Some(notice) = notice else {
        return;
    };
    eprintln!("{notice}");
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        app.dialog()
            .message(notice)
            .title("Startup after reboot")
            .kind(MessageDialogKind::Warning)
            .blocking_show();
    })
    .await;
}

async fn start_peer(owc: &Path, data: &Path) -> Result<String, String> {
    let (stdout, notice) = start_peer_with_notice(owc, data).await?;
    show_service_notice(None, notice);
    Ok(stdout)
}

async fn start_peer_with_notice(
    owc: &Path,
    data: &Path,
) -> Result<(String, Option<String>), String> {
    run_owc_with_notice(owc, data, &["peer", "start"]).await
}

async fn run_owc(owc: &Path, data: &Path, args: &[&str]) -> Result<String, String> {
    let (stdout, _) = run_owc_with_notice(owc, data, args).await?;
    Ok(stdout)
}

async fn run_owc_with_notice(
    owc: &Path,
    data: &Path,
    args: &[&str],
) -> Result<(String, Option<String>), String> {
    let output = owc_command(owc)
        .kill_on_drop(true)
        .arg("--data")
        .arg(data)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("could not run {}: {error}", owc.display()))?;
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if output.status.success() {
        let notice = owc_control::service::extract_service_notice(&said);
        return Ok((
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            notice,
        ));
    }
    if said.is_empty() {
        Err(format!(
            "owc {} stopped with {}",
            args[..2].join(" "),
            output.status
        ))
    } else {
        Err(said)
    }
}

#[tauri::command]
async fn status(state: State<'_, Connections>) -> Result<NetworkStatus, String> {
    state.active()?.status().await
}

async fn update_browser_sandbox(
    session: &Session,
    allow_no_sandbox: bool,
) -> Result<owc_control::BrowserCheck, String> {
    session
        .call(true, None, |client| {
            client.set_browser_sandbox(allow_no_sandbox)
        })
        .await
}

#[tauri::command]
async fn set_browser_sandbox(
    state: State<'_, Connections>,
    generation: u64,
    allow_no_sandbox: bool,
) -> Result<owc_control::BrowserCheck, String> {
    update_browser_sandbox(&state.session(generation)?, allow_no_sandbox).await
}

async fn run_reinstall_browser(session: &Session) -> Result<owc_control::BrowserCheck, String> {
    session.call(true, None, Client::reinstall_browser).await
}

#[tauri::command]
async fn reinstall_browser(
    state: State<'_, Connections>,
    generation: u64,
) -> Result<owc_control::BrowserCheck, String> {
    run_reinstall_browser(&state.session(generation)?).await
}

#[tauri::command]
async fn peer_reports(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
) -> Result<owc_control::reports::NetworkView, String> {
    state
        .session(generation)?
        .call(false, Some(&network_id), Client::reports)
        .await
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
    generation: u64,
    network_id: String,
    request: NewCrawl,
) -> Result<(), String> {
    crawls::check_capture_limit(request.limit)?;
    let args = owc_control::CrawlArgs {
        pattern: request.pattern,
        from: request.from,
        limit: request.limit,
    };
    state
        .session(generation)?
        .call(true, Some(&network_id), |client| client.request_crawl(args))
        .await
}

#[derive(Debug, Serialize)]
struct LogEntry {
    id: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

async fn recent_logs(session: &Session, level: Option<&str>) -> Result<Vec<LogEntry>, String> {
    let logs = session
        .call(false, None, |client| {
            client.logs(owc_control::MAX_LOG_ENTRIES, level)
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
async fn logs(
    state: State<'_, Connections>,
    generation: u64,
    level: Option<String>,
) -> Result<Vec<LogEntry>, String> {
    recent_logs(&state.session(generation)?, level.as_deref()).await
}

const MENU_EVENT: &str = "menu";
const NEW_CRAWL: &str = "new-crawl";
const CLOSE_RESEARCH: &str = "close-research";
const CLOSE_WINDOW: &str = "close-window";
const REFRESH: &str = "refresh";

const GO_ITEMS: [(&str, &str, &str); 7] = [
    ("go-browse", "Browse", "CmdOrCtrl+1"),
    ("go-sql", "SQL", "CmdOrCtrl+2"),
    ("go-agent", "Agent", "CmdOrCtrl+3"),
    ("go-crawls", "Crawls", "CmdOrCtrl+4"),
    ("go-logs", "Logs", "CmdOrCtrl+6"),
    ("go-network", "Network", "CmdOrCtrl+7"),
    ("go-views", "Views", "CmdOrCtrl+8"),
];

fn is_app_command(id: &str) -> bool {
    id == NEW_CRAWL
        || id == CLOSE_RESEARCH
        || id == REFRESH
        || GO_ITEMS.iter().any(|(item, _, _)| *item == id)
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
            &item(app, (CLOSE_RESEARCH, "Close Research", "CmdOrCtrl+W"))?,
            &item(app, (CLOSE_WINDOW, "Close Window", "CmdOrCtrl+Shift+W"))?,
        ],
    )?;
    #[cfg(target_os = "windows")]
    {
        file.append(&separator()?)?;
        file.append(&PredefinedMenuItem::quit(app, None)?)?;
    }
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

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn close_main_window<R: Runtime>(app: &AppHandle<R>, event: &tauri::RunEvent) {
    if let tauri::RunEvent::WindowEvent {
        label,
        event: tauri::WindowEvent::CloseRequested { api, .. },
        ..
    } = event
        && label == "main"
    {
        let _ = app.emit(computers::MAIN_WINDOW_CLOSING, ());
        if let Some(window) = app.get_webview_window(label)
            && window.hide().is_ok()
        {
            api.prevent_close();
        }
    }
}

pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "windows")]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        if let Err(error) = menu_bar::open(app) {
            eprintln!("Could not open window: {error}");
        }
    }));
    builder
        .setup(|app| {
            let data = resolve_data_dir(None)?;
            app.manage(Connections::load(
                app.path().app_config_dir()?.join("computers.json"),
                data.clone(),
            )?);
            app.manage(update::AppUpdateState::new(data.clone()));
            std::thread::spawn(owc_ai::warm_shell_path);
            tauri::async_runtime::spawn(install_browser(data));
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            menu_bar::setup(app.handle())?;
            Ok(())
        })
        .menu(build_menu)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            #[cfg(any(target_os = "macos", target_os = "windows"))]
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
            if id == CLOSE_WINDOW {
                if let Some(window) = app.get_webview_window("main") {
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    let _ = window.hide();
                    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                    let _ = window.close();
                }
                return;
            }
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
        .manage(agent::AgentSessions::default())
        .invoke_handler(tauri::generate_handler![
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            menu_bar::update_menu_bar,
            agent::agent_harnesses,
            agent::agent_start_session,
            agent::agent_start_sql_fix,
            agent::agent_send_sql_fix,
            agent::agent_start_view_proposal,
            agent::agent_prompt,
            agent::agent_models,
            agent::agent_respond_permission,
            agent::agent_cancel_turn,
            agent::agent_close_session,
            connection::saved_connections,
            connection::select_connection,
            connection::confirm_connection,
            crawl,
            crawls::check_pattern,
            crawls::crawl_choices,
            crawls::pattern_start,
            crawls::list_crawls,
            crawls::crawl_status,
            views::list_views,
            views::save_view,
            views::delete_view,
            logs,
            status,
            set_browser_sandbox,
            reinstall_browser,
            peer_reports,
            connection::peer_action,
            connection::local::choose_setup_file,
            connection::local::review_setup,
            connection::local::finish_setup,
            connection::local::quick_start,
            connection::local::review_delete,
            connection::local::delete_peer,
            connection::local::suggested_network_name,
            connection::local::network_invitation,
            sql,
            cancel_sql,
            query,
            cancel_query,
            export_csv,
            reads::discover,
            connection::fleet::fleet_peer,
            computers::review_computer,
            computers::add_computer,
            computers::remove_computer,
            computers::mark_computers,
            computers::forget_computer,
            computers::computer_there,
            computers::older_data,
            sign_in::sign_in,
            sign_in::ssh_hosts,
            setup::update::check_member,
            setup::update::change_member,
            connection::forget_connection,
            update::app_update_status,
            update::check_app_update,
            update::stage_fleet_update,
            update::apply_app_update,
        ])
        .build(tauri::generate_context!())
        .expect("the desktop app failed to start")
        .run(|app, event| {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            close_main_window(app, &event);
            #[cfg(target_os = "macos")]
            if matches!(event, tauri::RunEvent::Reopen { .. })
                && let Err(error) = menu_bar::open(app)
            {
                eprintln!("Could not reopen window: {error}");
            }
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<agent::AgentSessions>().shutdown();
                app.state::<Connections>().shutdown();
            }
        });
}

#[cfg(test)]
pub(crate) fn test_tempdir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        tempfile::tempdir_in("/tmp").unwrap()
    }
    #[cfg(not(unix))]
    {
        tempfile::tempdir().unwrap()
    }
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
        let folder = test_tempdir();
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
        assert!(started.contains(&peer_id[..12]), "{started}");
        assert!(again.unwrap_err().contains("is already running"));
        assert!(stopped.unwrap().success());
    }
}
