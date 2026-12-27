use std::{path::Path, process::Stdio, time::Duration};

use owc_control::remote::{LOST, Peer};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Listener, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};

use crate::{
    bundled_owc,
    connection::{Choices, Connection, Connections, Pending, Target},
    reads,
    setup::update,
};

const STEP: &str = "computer-step";
pub(crate) const MAIN_WINDOW_CLOSING: &str = "main-window-closing";
pub(crate) const LIMIT: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Clone, Serialize)]
struct Step<'a> {
    ssh: &'a str,
    #[serde(flatten)]
    step: &'a Value,
}

fn there(ssh: &str) -> Target {
    Target {
        ssh: Some(ssh.into()),
        data: None,
    }
}

async fn run(data: &Path, args: &[&str], mut step: impl FnMut(&Value)) -> Result<Value, String> {
    let mut child = Command::new(bundled_owc()?)
        .arg("--data")
        .arg(data)
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut errors = child.stderr.take().unwrap();
    let mut message = String::new();
    let read = async {
        let mut last = Value::Null;
        while let Some(line) = lines.next_line().await.map_err(|_| LOST)? {
            let value: Value = serde_json::from_str(&line).map_err(|_| LOST)?;
            if value["step"].is_string() {
                step(&value);
            } else {
                last = value;
            }
        }
        Ok::<_, String>(last)
    };
    let work = async { tokio::join!(read, errors.read_to_string(&mut message)) };
    let (last, _) = timeout(LIMIT, work).await.map_err(|_| LOST)?;
    let status = child.wait().await.map_err(|_| LOST)?;
    if status.success() {
        return last;
    }
    let message = message.trim();
    Err(match message.strip_prefix("owc: ").unwrap_or(message) {
        "" => LOST.into(),
        message => message.into(),
    })
}

#[tauri::command]
pub async fn review_computer(state: State<'_, Connections>, ssh: String) -> Result<Value, String> {
    run(
        &state.local_data_dir(),
        &["fleet", "add", &ssh, "--review"],
        |_| {},
    )
    .await
}

#[tauri::command]
pub async fn add_computer(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    ssh: String,
    review: Value,
    keep: Option<String>,
) -> Result<Choices, String> {
    state.check_generation(generation)?;
    let data = state.local_data_dir();
    let tell = |step: &Value| {
        if step["step"] == "notice"
            && let Some(message) = step["message"].as_str()
        {
            crate::show_service_notice(Some(&app), Some(message.to_owned()));
        }
        let _ = app.emit(STEP, Step { ssh: &ssh, step });
    };
    let network_name = review["networkName"].clone();
    let discard = review["discard"] == true;
    let mut review = review;
    if review["preparation"] == "update" {
        tell(&serde_json::json!({ "step": "updating" }));
        let notice = update::bring_up_to_date(&ssh).await?;
        crate::show_service_notice(Some(&app), notice);
        review = run(&data, &["fleet", "add", &ssh, "--review"], |_| {}).await?;
    }
    let reviewed = serde_json::json!({
        "computer": review["computer"],
        "peerId": review["peer"]["peerId"],
        "networkName": network_name,
    })
    .to_string();
    let mut args = vec!["fleet", "add", &ssh, "--reviewed", &reviewed];
    if let Some(keep) = &keep {
        args.extend(["--keep", keep]);
    }
    if discard {
        args.push("--discard");
    }
    let added = run(&data, &args, tell).await?;
    let id = |key: &str| added[key].as_str().map(str::to_owned).ok_or(LOST);
    let before = state
        .snapshot()
        .saved
        .into_iter()
        .find(|c| c.target == there(&ssh));
    if let Some(before) = before
        && before.peer_id != id("peerId")?
    {
        let gone = ["fleet", "remove", &before.peer_id, "--steps"];
        let _ = run(&data, &gone, |_| {}).await;
    }
    state.record(
        generation,
        id("here")?,
        Some(Connection {
            target: there(&ssh),
            peer_id: id("peerId")?,
            pending: None,
            name: review["computer"]["hostname"].as_str().map(str::to_owned),
        }),
    )
}

pub(crate) async fn remove(
    app: Option<&AppHandle>,
    data: &Path,
    args: &[&str],
    id: &str,
    ssh: &str,
) -> Result<(), String> {
    if !id.bytes().all(|b| b.is_ascii_hexdigit()) || id.len() != 64 {
        return Err("Check which peer to remove and try again.".into());
    }
    let Some(app) = app else {
        return run(data, args, |_| {}).await.map(|_| ());
    };
    let tell = |step: &Value| {
        if let Some(message) = step["message"].as_str() {
            app.dialog()
                .message(message)
                .title("Pages handed over")
                .kind(MessageDialogKind::Warning)
                .show(|_| {});
        }
        let _ = app.emit(STEP, Step { ssh, step });
    };
    cancellable(app, id, run(data, args, tell)).await
}

async fn cancellable<R: tauri::Runtime>(
    app: &AppHandle<R>,
    id: &str,
    work: impl Future<Output = Result<Value, String>>,
) -> Result<(), String> {
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let listener = app.once(format!("cancel-removal-{id}"), move |_| {
        let _ = cancel.send(());
    });
    let (close, closed) = tokio::sync::oneshot::channel();
    let window = app.once(MAIN_WINDOW_CLOSING, move |_| {
        let _ = close.send(());
    });
    let result = tokio::select! {
        result = work => result.map(|_| ()),
        _ = cancelled => Err("Removal cancelled.".into()),
        _ = closed => Err("Removal cancelled.".into()),
    };
    app.unlisten(window);
    app.unlisten(listener);
    result
}

#[tauri::command]
pub async fn remove_computer(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    peer_id: String,
    ssh: Option<String>,
    discard: bool,
) -> Result<Choices, String> {
    state.check_generation(generation)?;
    let data = state.local_data_dir();
    let mut args = vec!["fleet", "remove", &peer_id, "--steps"];
    if let Some(ssh) = &ssh {
        args.extend(["--over", ssh]);
    }
    if discard {
        args.push("--discard");
    }
    remove(
        Some(&app),
        &data,
        &args,
        &peer_id,
        ssh.as_deref().unwrap_or_default(),
    )
    .await?;
    state.change_saved(generation, |saved| {
        saved.retain(|c| {
            c.target.ssh.is_none()
                || c.peer_id != peer_id
                || (ssh.is_none() && c.pending == Some(Pending::Remove))
        });
    })
}

#[tauri::command]
pub fn forget_computer(
    state: State<'_, Connections>,
    generation: u64,
    ssh: String,
) -> Result<Choices, String> {
    state.change_saved(generation, |saved| {
        saved.retain(|c| c.target.ssh.as_ref() != Some(&ssh));
    })
}

#[tauri::command]
pub fn mark_computers(
    state: State<'_, Connections>,
    generation: u64,
    peer_id: Option<String>,
    pending: Option<Pending>,
) -> Result<Choices, String> {
    state.change_saved(generation, |saved| {
        for computer in saved.iter_mut().filter(|c| c.target.ssh.is_some()) {
            if peer_id.as_ref().is_none_or(|id| *id == computer.peer_id) {
                computer.pending = pending;
            }
        }
    })
}

#[tauri::command]
pub async fn computer_there(ssh: String) -> Result<Option<Peer>, String> {
    reads::find(&there(&ssh)).await
}

#[derive(Serialize)]
pub struct OlderData {
    folder: String,
    bytes: u64,
}

fn size(folder: &Path) -> u64 {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            Some(if meta.is_dir() {
                size(&entry.path())
            } else {
                meta.len()
            })
        })
        .sum()
}

#[tauri::command(async)]
pub fn older_data(state: State<'_, Connections>) -> Vec<OlderData> {
    let mut found: Vec<_> = std::fs::read_dir(state.local_data_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("older-data")
        })
        .map(|entry| OlderData {
            folder: entry.path().display().to_string(),
            bytes: size(&entry.path()),
        })
        .collect();
    found.sort_by(|a, b| a.folder.cmp(&b.folder));
    found
}

#[tokio::test]
async fn closing_the_main_window_cancels_a_handover_even_if_the_app_stays_open() {
    let app = tauri::test::mock_app();
    let handle = app.handle().clone();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let copying = async move {
        app.run_return(move |app, event| {
            crate::close_main_window(app, &event);
            match event {
                tauri::RunEvent::Ready => window.close().unwrap(),
                tauri::RunEvent::WindowEvent {
                    event: tauri::WindowEvent::CloseRequested { .. },
                    ..
                } => window.destroy().unwrap(),
                _ => {}
            }
        });
        std::future::pending().await
    };
    let result = timeout(Duration::from_secs(5), cancellable(&handle, "abc", copying))
        .await
        .unwrap();
    assert_eq!(result, Err("Removal cancelled.".into()));
}
