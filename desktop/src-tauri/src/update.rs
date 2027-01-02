use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;

use owc_control::{Client, ClientError, peer_dir};
use owc_update::{
    CachedCheck, CheckOutcome, DesktopInstall, ReleaseInfo, ReleaseSource, StagedDesktop,
    cached_update, check_desktop_install_target, check_for_update, cleanup_install_dir,
    current_target, install_staged_desktop, is_newer, now_unix_secs, read_fresh_cache,
    stage_desktop, sync_desktop_links, updates_disabled, write_cache,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

pub const APP_UPDATE_EVENT: &str = "owc:app-update";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Staging,
    ReadyToRestart,
    Applying,
    CheckFailed,
    UpdateFailed,
    ReopenNeeded,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_url: Option<String>,
    pub state: UpdatePhase,
    pub can_self_update: bool,
    pub block_reason: Option<String>,
    pub error: Option<String>,
    pub triggered_by_fleet: bool,
}

pub struct AppUpdateState {
    data_dir: PathBuf,
    status: Mutex<AppUpdateStatus>,
    staged: tokio::sync::Mutex<Option<StagedDesktop>>,
    attempted_fleet: Mutex<HashSet<String>>,
}

impl AppUpdateState {
    pub fn new(data_dir: PathBuf) -> Self {
        if let Ok(exe) = std::env::current_exe() {
            cleanup_install_dir(&exe);
        }
        let current_version = env!("CARGO_PKG_VERSION").to_owned();
        let (can_self_update, block_reason) = install_eligibility();
        let cached = if updates_disabled() {
            None
        } else {
            cached_update(&data_dir, &current_version, now_unix_secs())
        };
        let (state, latest_version, release_url) = match cached {
            Some(info) => (UpdatePhase::Available, Some(info.version), Some(info.url)),
            None => (UpdatePhase::Idle, None, None),
        };
        Self {
            data_dir,
            status: Mutex::new(AppUpdateStatus {
                current_version,
                latest_version,
                release_url,
                state,
                can_self_update,
                block_reason,
                error: None,
                triggered_by_fleet: false,
            }),
            staged: tokio::sync::Mutex::new(None),
            attempted_fleet: Mutex::new(HashSet::new()),
        }
    }

    fn snapshot(&self) -> AppUpdateStatus {
        self.status.lock().unwrap().clone()
    }

    fn set_status(
        &self,
        app: &AppHandle,
        mutate: impl FnOnce(&mut AppUpdateStatus),
    ) -> AppUpdateStatus {
        let next = {
            let mut guard = self.status.lock().unwrap();
            mutate(&mut guard);
            guard.clone()
        };
        let _ = app.emit(APP_UPDATE_EVENT, &next);
        next
    }
}

fn install_eligibility() -> (bool, Option<String>) {
    if let Err(error) = current_target() {
        return (false, Some(format!("{error:#}")));
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            return (
                false,
                Some(format!("cannot locate app executable: {error}")),
            );
        }
    };
    match check_desktop_install_target(&exe) {
        Ok(_) => (true, None),
        Err(error) => (false, Some(format!("{error:#}"))),
    }
}

#[tauri::command]
pub fn app_update_status(state: State<'_, AppUpdateState>) -> AppUpdateStatus {
    state.snapshot()
}

#[tauri::command]
pub async fn check_app_update(
    app: AppHandle,
    state: State<'_, AppUpdateState>,
    force: bool,
) -> Result<AppUpdateStatus, String> {
    let current = state.snapshot();
    if matches!(
        current.state,
        UpdatePhase::Staging
            | UpdatePhase::ReadyToRestart
            | UpdatePhase::Applying
            | UpdatePhase::ReopenNeeded
    ) {
        return Ok(current);
    }
    if updates_disabled() {
        return Ok(state.set_status(&app, |s| {
            s.state = UpdatePhase::Idle;
            s.error = None;
        }));
    }
    if !force
        && let Some(cached) = read_fresh_cache(&state.data_dir, now_unix_secs())
        && cached.error.is_none()
        && let Some(info) = cached.latest
    {
        let newer = is_newer(&current.current_version, &info.version).unwrap_or(false);
        return Ok(state.set_status(&app, |s| {
            s.latest_version = Some(info.version);
            s.release_url = Some(info.url);
            s.error = None;
            s.state = if newer {
                UpdatePhase::Available
            } else {
                UpdatePhase::UpToDate
            };
        }));
    }

    state.set_status(&app, |s| {
        s.state = UpdatePhase::Checking;
        s.error = None;
    });

    let source = ReleaseSource::from_env();
    match check_for_update(&source, &current.current_version, Some(&state.data_dir)).await {
        Ok(CheckOutcome::UpdateAvailable { latest, .. }) => Ok(state.set_status(&app, |s| {
            s.latest_version = Some(latest.version);
            s.release_url = Some(latest.url);
            s.state = UpdatePhase::Available;
            s.error = None;
        })),
        Ok(CheckOutcome::UpToDate { latest, .. } | CheckOutcome::Ahead { latest, .. }) => Ok(state
            .set_status(&app, |s| {
                s.latest_version = Some(latest);
                s.release_url = None;
                s.state = UpdatePhase::UpToDate;
                s.error = None;
            })),
        Ok(CheckOutcome::Disabled) => Ok(state.set_status(&app, |s| {
            s.state = UpdatePhase::Idle;
            s.error = None;
        })),
        Err(error) => Ok(state.set_status(&app, |s| {
            s.state = UpdatePhase::CheckFailed;
            s.error = Some(format!("Could not check for updates: {error:#}"));
        })),
    }
}

#[tauri::command]
pub async fn stage_fleet_update(
    app: AppHandle,
    state: State<'_, AppUpdateState>,
    target_version: String,
) -> Result<AppUpdateStatus, String> {
    if updates_disabled() {
        return Ok(state.snapshot());
    }
    let snapshot = state.snapshot();
    if !is_newer(&snapshot.current_version, &target_version).unwrap_or(false) {
        return Ok(snapshot);
    }
    if matches!(
        snapshot.state,
        UpdatePhase::Staging | UpdatePhase::Applying | UpdatePhase::ReopenNeeded
    ) {
        return Ok(snapshot);
    }
    if snapshot.state == UpdatePhase::ReadyToRestart
        && snapshot.latest_version.as_deref() == Some(target_version.as_str())
    {
        return Ok(snapshot);
    }
    {
        let mut attempted = state.attempted_fleet.lock().unwrap();
        if !attempted.insert(target_version.clone()) {
            return Ok(snapshot);
        }
    }
    let source = ReleaseSource::from_env();
    if !snapshot.can_self_update {
        return Ok(state.set_status(&app, |s| {
            s.latest_version = Some(target_version.clone());
            s.release_url = Some(source.tag_url(&target_version));
            s.state = UpdatePhase::Available;
            s.triggered_by_fleet = true;
            s.error = None;
        }));
    }
    let Ok(target_triple) = current_target() else {
        return Ok(snapshot);
    };

    state.set_status(&app, |s| {
        s.latest_version = Some(target_version.clone());
        s.release_url = Some(source.tag_url(&target_version));
        s.state = UpdatePhase::Staging;
        s.triggered_by_fleet = true;
        s.error = None;
    });

    match stage_desktop(
        &source,
        &snapshot.current_version,
        &target_version,
        target_triple,
        Some(&state.data_dir),
        true,
    )
    .await
    {
        Ok(staged) => {
            let version = staged.version.clone();
            let url = staged.url.clone();
            let _ = write_cache(
                &state.data_dir,
                &CachedCheck {
                    checked_at: now_unix_secs(),
                    latest: Some(ReleaseInfo {
                        version: version.clone(),
                        url: url.clone(),
                    }),
                    error: None,
                },
            );
            *state.staged.lock().await = Some(staged);
            Ok(state.set_status(&app, |s| {
                s.latest_version = Some(version);
                s.release_url = Some(url);
                s.state = UpdatePhase::ReadyToRestart;
                s.triggered_by_fleet = true;
                s.error = None;
            }))
        }
        Err(error) => Ok(state.set_status(&app, |s| {
            s.state = UpdatePhase::UpdateFailed;
            s.error = Some(format!(
                "Could not prepare update {target_version}: {error:#}"
            ));
        })),
    }
}

#[tauri::command]
pub async fn apply_app_update(
    app: AppHandle,
    state: State<'_, AppUpdateState>,
) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Cannot locate app executable: {error}"))?;
    let install_target =
        check_desktop_install_target(&exe).map_err(|error| format!("{error:#}"))?;
    let target_triple = current_target().map_err(|error| format!("{error:#}"))?;
    let snapshot = state.snapshot();
    let target_version = snapshot
        .latest_version
        .clone()
        .ok_or_else(|| "No newer release is ready to install.".to_owned())?;

    let mut staged_guard = state.staged.lock().await;
    let needs_stage = staged_guard
        .as_ref()
        .is_none_or(|staged| staged.version != target_version);
    if needs_stage {
        state.set_status(&app, |s| {
            s.state = UpdatePhase::Staging;
            s.error = None;
        });
        let source = ReleaseSource::from_env();
        let staged = match stage_desktop(
            &source,
            &snapshot.current_version,
            &target_version,
            target_triple,
            Some(&state.data_dir),
            true,
        )
        .await
        {
            Ok(staged) => staged,
            Err(error) => {
                let message = format!("{error:#}");
                state.set_status(&app, |s| {
                    s.state = UpdatePhase::UpdateFailed;
                    s.error = Some(message.clone());
                });
                return Err(message);
            }
        };
        *staged_guard = Some(staged);
    }

    let staged = staged_guard
        .as_ref()
        .ok_or_else(|| "Staged update disappeared.".to_owned())?;

    state.set_status(&app, |s| {
        s.state = UpdatePhase::Applying;
        s.error = None;
    });

    let local_peer = peer_dir(&state.data_dir);
    let mut restart_peer = false;
    match Client::connect(&local_peer).await {
        Ok(client) => {
            if let Err(error) = client.stop().await {
                let message =
                    format!("Could not stop the local peer, so nothing was replaced: {error}");
                state.set_status(&app, |s| {
                    s.state = UpdatePhase::UpdateFailed;
                    s.error = Some(message.clone());
                });
                return Err(message);
            }
            if let Err(error) = owc_control::service::stop_for_update(&state.data_dir) {
                let message =
                    format!("Could not stop the peer service, so nothing was replaced: {error}");
                state.set_status(&app, |s| {
                    s.state = UpdatePhase::UpdateFailed;
                    s.error = Some(message.clone());
                });
                return Err(message);
            }
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                if matches!(
                    Client::connect(&local_peer).await,
                    Err(ClientError::NotRunning(_))
                ) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            restart_peer = true;
        }
        Err(ClientError::NotRunning(_)) => {}
        Err(error) => {
            let message =
                format!("Could not check the local peer, so nothing was replaced: {error}");
            state.set_status(&app, |s| {
                s.state = UpdatePhase::UpdateFailed;
                s.error = Some(message.clone());
            });
            return Err(message);
        }
    }

    let relaunch_target = match install_staged_desktop(staged, &install_target) {
        Ok(path) => path,
        Err(error) => {
            if restart_peer && let Ok(old_owc) = crate::bundled_owc() {
                let _ = crate::start_peer(&old_owc, &state.data_dir).await;
            }
            let message = format!("{error:#}");
            state.set_status(&app, |s| {
                s.state = UpdatePhase::UpdateFailed;
                s.error = Some(message.clone());
            });
            return Err(message);
        }
    };

    if let Some(bin_dir) = std::env::var_os("OWC_INSTALL_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin")))
    {
        let _ = sync_desktop_links(&bin_dir, &install_target);
    }

    if restart_peer {
        let new_owc = install_target.bundled_owc_path();
        match crate::start_peer_with_notice(&new_owc, &state.data_dir).await {
            Ok((_, notice)) => crate::show_service_notice_and_wait(&app, notice).await,
            Err(error) => {
                let message = format!(
                    "Updated to {target_version}, but could not restart the peer: {error}. Start it after reopening the app."
                );
                state.set_status(&app, |s| {
                    s.state = UpdatePhase::UpdateFailed;
                    s.error = Some(message.clone());
                });
                return Err(message);
            }
        }
    }

    #[cfg(target_os = "windows")]
    release_single_instance(&app).await;

    let spawn_result = match &install_target {
        DesktopInstall::MacApp { app_dir, .. } => std::process::Command::new("open")
            .arg("-n")
            .arg(app_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        DesktopInstall::LinuxDir { .. } | DesktopInstall::WindowsDir { .. } => {
            std::process::Command::new(&relaunch_target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        }
    };
    if let Err(error) = spawn_result {
        let message = format!(
            "Updated to {target_version}, but could not reopen the app automatically: {error}. Quit and open it again."
        );
        state.set_status(&app, |s| {
            s.state = UpdatePhase::ReopenNeeded;
            s.error = Some(message.clone());
        });
        return Err(message);
    }

    drop(staged_guard);
    app.exit(0);
    Ok(())
}

#[cfg(target_os = "windows")]
async fn release_single_instance(app: &AppHandle) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let main_app = app.clone();
    if app
        .run_on_main_thread(move || {
            tauri_plugin_single_instance::destroy(&main_app);
            let _ = tx.send(());
        })
        .is_ok()
    {
        let _ = rx.await;
    } else {
        tauri_plugin_single_instance::destroy(app);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    const INNER_ENV: &str = "OWC_SINGLE_INSTANCE_RELAUNCH_INNER";
    const READY_MARKER: &str = "owc-single-instance-relaunch-ok";

    #[test]
    fn single_instance_destroy_allows_relaunch() {
        if std::env::var_os(INNER_ENV).is_some() {
            let first = tauri::test::mock_builder()
                .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap();
            tauri_plugin_single_instance::destroy(&first);
            let second = tauri::test::mock_builder()
                .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap();
            tauri_plugin_single_instance::destroy(&second);
            println!("{READY_MARKER}");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let output = std::process::Command::new(exe)
            .env(INNER_ENV, "1")
            .args([
                "--exact",
                "update::tests::single_instance_destroy_allows_relaunch",
                "--nocapture",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains(READY_MARKER),
            "relaunch helper did not complete (status {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
    }
}
