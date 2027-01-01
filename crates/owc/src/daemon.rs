use crate::running_peer::management::ActiveCrawls;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use owc_control::{
    COMMAND_BROWSER_REINSTALL, COMMAND_BROWSER_SANDBOX, COMMAND_CRAWL, COMMAND_DELETE_VIEW,
    COMMAND_DOCTOR, COMMAND_INVITE, COMMAND_LIST_VIEWS, COMMAND_LOGS, COMMAND_QUERY,
    COMMAND_SAVE_VIEW, COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, ControlError, ControlListener,
    ControlStream, CrawlReport, ErrorCode, LogEntry, MAX_FRAME_BYTES, MAX_LOG_ENTRIES,
    MAX_REQUEST_FRAME_BYTES, PROTOCOL_VERSION, QueryAnswer, RecentLogs, Request, Response, Value,
    read_frame_with_limit, write_frame,
};
use owc_crawl::{CrawlOutcome, CrawlRequest, CrawlStore, Ending, crawl_shared};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_sql::QueryLimits;
use owc_store::{Readers, RowsBuilder, RowsPolicy, TextBuilder};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::format::{capture_event, crawl_requests};
use crate::{
    discovery::Discovery,
    network::{Membership, SOLO_REFUSAL},
};

pub use crate::browser::OnlineCheck;
pub const DEFAULT_PROGRESS_CAPACITY: usize = 256;
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_BROWSER_CHECK: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct FleetAutoUpdate {
    pub source: owc_update::ReleaseSource,
    pub current_version: String,
    pub target_triple: String,
    pub install_path: Option<PathBuf>,
    pub target_path_override: Option<PathBuf>,
    pub poll_interval: Duration,
    pub jitter_max: Duration,
    pub run_browser_install: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServeOutcome {
    Stopped,
    RestartForUpdate {
        version: String,
        executable: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub progress_capacity: usize,
    pub write_timeout: Duration,
    pub browsers: Option<owc_browser::Browsers>,
    pub pause_indexing: Option<Arc<AtomicBool>>,
    pub fleet_auto_update: Option<FleetAutoUpdate>,
    pub online_check: crate::browser::OnlineCheck,
}

impl Default for DaemonOptions {
    fn default() -> DaemonOptions {
        DaemonOptions {
            progress_capacity: DEFAULT_PROGRESS_CAPACITY,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            browsers: None,
            pause_indexing: None,
            fleet_auto_update: None,
            online_check: crate::browser::OnlineCheck::default(),
        }
    }
}

type ShutdownBrowser = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
struct ConnectionContext {
    discovery: Arc<Discovery>,
    active_crawls: ActiveCrawls,
    progress_capacity: usize,
    write_timeout: Duration,
    stop_tx: mpsc::UnboundedSender<ControlStream>,
    crawl_req_tx: mpsc::UnboundedSender<CrawlSubmission>,
    readers: Arc<Readers>,
    crawl_store: Arc<CrawlStore>,
    peer_id: Arc<str>,
    doctor: Arc<tokio::sync::Mutex<()>>,
    folder: Arc<PathBuf>,
    browsers: owc_browser::Browsers,
    shutdown_browser: ShutdownBrowser,
}

struct CrawlSubmission {
    pattern: String,
    request: CrawlRequest,
    progress: mpsc::Sender<Result<Response, ControlError>>,
    multiple_crawls: bool,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    signal: watch::Sender<owc_crawl::Signal>,
}

struct ActiveCrawl(ActiveCrawls, Arc<str>);

impl ActiveCrawl {
    fn enter(active: ActiveCrawls, pattern: &str) -> Self {
        let pattern = Arc::<str>::from(pattern);
        active.lock().unwrap().push(pattern.clone());
        Self(active, pattern)
    }
}

impl Drop for ActiveCrawl {
    fn drop(&mut self) {
        self.0.lock().unwrap().retain(|p| !Arc::ptr_eq(p, &self.1));
    }
}

pub async fn serve<L, C, F>(
    data: PathBuf,
    fetcher: Fetcher<L, C>,
    shutdown: F,
) -> Result<(), String>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
    F: Future<Output = ()>,
{
    serve_with_options(data, fetcher, DaemonOptions::default(), shutdown).await
}

pub async fn serve_with_options<L, C, F>(
    data: PathBuf,
    fetcher: Fetcher<L, C>,
    options: DaemonOptions,
    shutdown: F,
) -> Result<(), String>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
    F: Future<Output = ()>,
{
    serve_with_update(data, fetcher, options, shutdown)
        .await
        .map(|_| ())
}

pub async fn serve_with_update<L, C, F>(
    data: PathBuf,
    fetcher: Fetcher<L, C>,
    options: DaemonOptions,
    shutdown: F,
) -> Result<ServeOutcome, String>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
    F: Future<Output = ()>,
{
    let DaemonOptions {
        progress_capacity,
        write_timeout,
        browsers,
        pause_indexing,
        fleet_auto_update,
        online_check,
    } = options;
    let peer = Arc::new(std::sync::OnceLock::<Arc<crate::running_peer::RunningPeer>>::new());
    let clock = peer.clone();
    let (saved, key, mut store) = Membership::open_store_with_clock(&data, move || {
        clock
            .get()
            .map_or(SystemTime::UNIX_EPOCH, |peer| peer.archive_now())
    })?;
    let peer_id = store.peer().to_string();
    let max_age = crate::release::settings()?.max_age();
    let solo = saved.solo;
    let has_bootstrap = saved.network.bootstrap.is_some();
    let discovery = Arc::new(Discovery::start(&data, saved.network, key, solo).await?);
    let started = tokio::time::Instant::now();
    tracing::info!(peer = %peer_id, "peer started");
    let listener = match ControlListener::bind(&data) {
        Ok(listener) => listener,
        Err(error) => {
            let error = format!("{}: {error}", data.display());
            log_stopped(&peer_id, started, Some(&error));
            return Err(error);
        }
    };
    let readers = Readers::new();
    let running_peer = discovery.running_peer.clone();
    peer.set(running_peer.clone()).unwrap();
    let clock = running_peer.clone();
    let policy = RowsPolicy {
        now: Box::new(move || clock.archive_now()),
        max_age,
        pause_indexing,
        ..running_peer.rows_policy()
    };
    let rows_builder =
        RowsBuilder::start_with(data.clone(), Arc::clone(&readers), policy, |error| {
            tracing::warn!(%error, "building rows failed");
        });
    store.tell_when_changed(rows_builder.waker());
    let text_builder = TextBuilder::start(data.clone(), Arc::clone(&readers), |error| {
        tracing::warn!(%error, "building the text index failed");
    });
    let (deadline, mut due) = watch::channel(None);
    let running_peer = Arc::clone(&discovery.running_peer);
    store.measure_resources(move || running_peer.resources());
    let running_peer = Arc::clone(&discovery.running_peer);
    store.on_deadline(move |when, open, sealed| {
        deadline.send_replace(when);
        if running_peer.open.swap(open, Ordering::Relaxed) > open {
            running_peer.archive_sealed(sealed);
        }
    });
    let crawl_store =
        Arc::new(CrawlStore::new(store, Arc::clone(&readers)).with_network(discovery.clone()));
    discovery
        .running_peer
        .writer
        .set(Arc::downgrade(&crawl_store))
        .unwrap();
    let browsers =
        browsers.unwrap_or_else(|| owc_browser::Browsers::new(data.parent().unwrap_or(&data)));
    let fetcher = if fetcher.has_browser() {
        fetcher
    } else {
        fetcher.with_browsers(browsers.clone())
    };
    let fetcher = Arc::new(fetcher);
    discovery.running_peer.enable_crawling(fetcher.clone());
    let browser_check = tokio::spawn(crate::browser::keep_checking(
        browsers.clone(),
        Arc::clone(&discovery.running_peer),
        online_check,
    ));
    let shutdown_fetcher = Arc::clone(&fetcher);
    let shutdown_browser: ShutdownBrowser = Arc::new(move || {
        let fetcher = Arc::clone(&shutdown_fetcher);
        Box::pin(async move {
            fetcher.shutdown_browser().await;
        })
    });
    let data = Arc::new(data);
    let active_crawls = discovery.running_peer.active_crawls.clone();

    let (cancel_tx, cancel_rx) = watch::channel(owc_crawl::Signal::Running);
    let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<ControlStream>();
    let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel::<String>();
    let (crawl_req_tx, mut crawl_req_rx) = mpsc::unbounded_channel::<CrawlSubmission>();
    let (restart_tx, mut restart_rx) = mpsc::unbounded_channel::<(String, PathBuf)>();

    let fleet_updater = (!solo)
        .then_some(fleet_auto_update)
        .flatten()
        .map(|config| {
            tokio::spawn(follow_fleet_updates(
                Arc::clone(&discovery),
                Arc::clone(&data),
                config,
                restart_tx,
            ))
        });

    let mut crawl_tasks = JoinSet::new();
    let mut conn_tasks = JoinSet::new();
    let mut stop_waiters = Vec::new();
    let mut fatal_error = None;
    let mut restart_for_update = None;

    let conn_ctx = ConnectionContext {
        discovery: Arc::clone(&discovery),
        active_crawls: Arc::clone(&active_crawls),
        progress_capacity,
        write_timeout,
        stop_tx: stop_tx.clone(),
        crawl_req_tx: crawl_req_tx.clone(),
        readers,
        crawl_store: Arc::clone(&crawl_store),
        peer_id: peer_id.as_str().into(),
        doctor: Arc::default(),
        folder: Arc::clone(&data),
        browsers,
        shutdown_browser,
    };

    let exchange = discovery.exchange(&data);
    let mut replicate = Box::pin(discovery.replicate());
    let mut reporting = Box::pin(discovery.reporting());
    let mover = data.parent().map(PathBuf::from).map(|root| {
        tokio::spawn(crate::moving::run(
            root,
            Arc::clone(&discovery),
            has_bootstrap,
            cancel_rx.clone(),
        ))
    });
    let mut sealing = Box::pin(seal_when_due(
        Arc::clone(&crawl_store),
        due.clone(),
        &discovery.running_peer,
    ));
    tokio::pin!(exchange, shutdown);

    loop {
        tokio::select! {
            result = &mut sealing => {
                fatal_error = Some(format!("sealing archive: {result}"));
                break;
            }
            _ = &mut reporting => unreachable!(),
            _ = &mut replicate => unreachable!(),
            result = &mut exchange => {
                fatal_error = Some(match result {
                    Err(error) => format!("contribution exchange stopped: {error}"),
                    Ok(()) => "contribution exchange stopped".into(),
                });
                break;
            }
            _ = discovery.running_peer.deletion.notified() => break,
            _ = &mut shutdown => {
                break;
            }
            Some(stream) = stop_rx.recv() => {
                stop_waiters.push(stream);
                break;
            }
            Some(update) = restart_rx.recv() => {
                restart_for_update = Some(update);
                break;
            }
            Some(error) = fatal_rx.recv() => {
                fatal_error = Some(error);
                break;
            }
            Some(submission) = crawl_req_rx.recv() => {
                let crawl_store = Arc::clone(&crawl_store);
                let active_crawls = Arc::clone(&active_crawls);
                let cancel = cancel_rx.clone();
                let fatal_tx = fatal_tx.clone();
                crawl_tasks.spawn(async move {
                    run_crawl_worker(
                        crawl_store,
                        active_crawls,
                        cancel,
                        fatal_tx,
                        submission,
                    )
                    .await;
                });
            }
            Some(_) = crawl_tasks.join_next(), if !crawl_tasks.is_empty() => {}
            Some(_) = conn_tasks.join_next(), if !conn_tasks.is_empty() => {}
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        let ctx = conn_ctx.clone();
                        conn_tasks.spawn(async move {
                            handle_connection(stream, ctx).await;
                        });
                    }
                    Err(error) => {
                        fatal_error = Some(format!("control socket accept failed: {error}"));
                        break;
                    }
                }
            }
        }
    }

    let _ = cancel_tx.send(owc_crawl::Signal::Shutdown);
    browser_check.abort();
    let _ = timeout(Duration::from_secs(5), browser_check).await;
    if let Some(task) = fleet_updater {
        task.abort();
        let _ = timeout(Duration::from_secs(2), task).await;
    }
    if let Some(mut task) = mover
        && timeout(Duration::from_secs(3), &mut task).await.is_err()
    {
        task.abort();
        let _ = timeout(Duration::from_secs(2), task).await;
    }
    drop(replicate);
    drop(reporting);
    drop(conn_ctx);
    drop(sealing);
    crawl_req_rx.close();
    while let Some(submission) = crawl_req_rx.recv().await {
        let _ = submission.done.send(Err(ControlError::new(
            ErrorCode::Cancelled,
            "peer is stopping",
        )));
    }

    discovery.shutdown().await;
    while crawl_tasks.join_next().await.is_some() {}
    let _ = timeout(Duration::from_secs(7), fetcher.shutdown_browser()).await;

    if fatal_error.is_none()
        && let Ok(error) = fatal_rx.try_recv()
    {
        fatal_error = Some(error);
    }

    let _ = timeout(Duration::from_secs(1), async {
        while conn_tasks.join_next().await.is_some() {}
    })
    .await;
    conn_tasks.shutdown().await;

    let _ = tokio::task::spawn_blocking(move || drop((text_builder, rows_builder))).await;
    let remove_result = listener.remove();
    log_stopped(&peer_id, started, fatal_error.as_deref());
    drop(crawl_store);

    while let Ok(stream) = stop_rx.try_recv() {
        stop_waiters.push(stream);
    }
    let store_closed = async { while due.changed().await.is_ok() {} };
    let response = match timeout(write_timeout, store_closed).await {
        Ok(()) => Response::stopped(),
        Err(_) => Response::error(
            ErrorCode::StorageFailed,
            "the peer is still closing its store; wait before restarting it",
        ),
    };
    for mut stream in stop_waiters {
        let _ = timeout(write_timeout, write_frame(&mut stream, &response)).await;
    }

    if let Some(error) = fatal_error {
        return Err(error);
    }
    remove_result.map_err(|error| format!("removing control socket failed: {error}"))?;
    if let Some((version, executable)) = restart_for_update {
        Ok(ServeOutcome::RestartForUpdate {
            version,
            executable,
        })
    } else {
        Ok(ServeOutcome::Stopped)
    }
}

async fn follow_fleet_updates(
    discovery: Arc<Discovery>,
    peer_folder: Arc<PathBuf>,
    config: FleetAutoUpdate,
    restart_tx: mpsc::UnboundedSender<(String, PathBuf)>,
) {
    use rand::RngExt;
    use std::collections::HashSet;

    let mut attempted: HashSet<String> = HashSet::new();
    let data_dir = peer_folder.parent();
    loop {
        tokio::time::sleep(config.poll_interval).await;
        let Some(target_version) = discovery.newer_fleet_version(&config.current_version) else {
            continue;
        };
        if !attempted.insert(target_version.clone()) {
            continue;
        }
        let exec_path = if let Some(override_path) = &config.target_path_override {
            override_path.clone()
        } else {
            let Some(exe) = &config.install_path else {
                tracing::warn!(
                    version = %target_version,
                    reason = "could not locate running owc executable",
                    "fleet update skipped"
                );
                continue;
            };
            match owc_update::check_cli_install_target(exe) {
                Ok(path) => path,
                Err(error) => {
                    tracing::warn!(
                        version = %target_version,
                        reason = format!("{error:#}"),
                        "fleet update skipped"
                    );
                    continue;
                }
            }
        };

        tracing::info!(version = %target_version, "fleet update started");
        let staged = match owc_update::stage_cli(
            &config.source,
            &config.current_version,
            &target_version,
            &config.target_triple,
            data_dir,
            config.run_browser_install,
        )
        .await
        {
            Ok(staged) => staged,
            Err(error) => {
                tracing::error!(
                    version = %target_version,
                    error = format!("{error:#}"),
                    "fleet update failed"
                );
                continue;
            }
        };

        if !config.jitter_max.is_zero() {
            let max_ms = u64::try_from(config.jitter_max.as_millis()).unwrap_or(30_000);
            let delay = Duration::from_millis(rand::rng().random_range(0..=max_ms));
            tokio::time::sleep(delay).await;
        }

        if let Err(error) =
            owc_update::replace_executable(&staged.binary, config.target_path_override.as_deref())
        {
            tracing::error!(
                version = %target_version,
                error = format!("{error:#}"),
                "fleet update failed"
            );
            continue;
        }

        if let Some(dir) = data_dir {
            let _ = owc_update::write_cache(
                dir,
                &owc_update::CachedCheck {
                    checked_at: owc_update::now_unix_secs(),
                    latest: Some(owc_update::ReleaseInfo {
                        version: staged.version.clone(),
                        url: config.source.tag_url(&staged.version),
                    }),
                    error: None,
                },
            );
        }

        tracing::info!(version = %staged.version, "fleet update restarting");
        let _ = restart_tx.send((staged.version, exec_path));
        return;
    }
}

async fn seal_when_due(
    store: Arc<CrawlStore>,
    mut due: watch::Receiver<Option<SystemTime>>,
    peer: &crate::running_peer::RunningPeer,
) -> std::io::Error {
    let mut checked = None;
    loop {
        let next = *due.borrow_and_update();
        if let Some(when) = next {
            let limit = Duration::from_secs(30);
            let wait = when.duration_since(peer.archive_now()).unwrap_or_default();
            let deferred = wait.is_zero() && checked == next;
            tokio::select! {
                _ = due.changed() => continue,
                _ = peer.board_matched.notified(), if deferred => {}
                _ = tokio::time::sleep(if deferred { limit } else { wait.min(limit) }) => {}
            }
            checked = (when <= peer.archive_now()).then_some(when);
            let store = Arc::clone(&store);
            match tokio::task::spawn_blocking(move || store.seal_due()).await {
                Ok(Ok(())) => {
                    if let Err(error) = peer.seal_followed_due().await {
                        return error;
                    }
                }
                Ok(Err(error)) => return error,
                Err(error) => return std::io::Error::other(error),
            }
        } else if let Err(error) = due.changed().await {
            return std::io::Error::other(error);
        }
    }
}

fn log_stopped(peer_id: &str, started: tokio::time::Instant, problem: Option<&str>) {
    let took_ms = started.elapsed().as_millis() as u64;
    match problem {
        Some(problem) => {
            tracing::error!(peer = %peer_id, problem, took_ms, "peer stopped");
        }
        None => tracing::info!(peer = %peer_id, took_ms, "peer stopped"),
    }
}

async fn run_crawl_worker(
    crawl_store: Arc<CrawlStore>,
    active_crawls: ActiveCrawls,
    mut cancel: watch::Receiver<owc_crawl::Signal>,
    fatal_tx: mpsc::UnboundedSender<String>,
    submission: CrawlSubmission,
) {
    let _active = ActiveCrawl::enter(active_crawls, &submission.pattern);
    let progress = submission.progress;
    let done = submission.done;
    let mut shown = 0;
    let signal = submission.signal;
    let crawl = crawl_shared(
        &crawl_store,
        &submission.request,
        signal.subscribe(),
        progress.closed(),
        |capture| {
            let response = match capture {
                owc_crawl::Update::Waiting(reason) => {
                    Response::crawl(format!("crawl for {}: {reason}", submission.pattern))
                }
                owc_crawl::Update::CatchUp => return,
                owc_crawl::Update::Page(page) => Response::capture(capture_event(page)),
                owc_crawl::Update::Saved {
                    name,
                    copies,
                    holders: dispatchers,
                    local,
                } => {
                    let warning = match (*copies, *local) {
                        (1, true) => "; only on this computer, not durable yet",
                        (1, false) => "; not durable yet",
                        _ => "",
                    };
                    Response::crawl(format!(
                        "crawl {name}: saved on {copies} of {dispatchers} dispatchers{warning}"
                    ))
                }
            };
            if progress.try_send(Ok(response)).is_ok()
                && matches!(capture, owc_crawl::Update::Page(_))
            {
                shown += 1;
            }
        },
    );
    let result = {
        tokio::pin!(crawl);
        tokio::select! {
            biased;
            _ = cancel.changed() => Ok(CrawlOutcome::Cancelled),
            result = &mut crawl => result,
        }
    };

    match result {
        Ok(CrawlOutcome::Finished(report)) => {
            let _ = done.send(Ok(CrawlReport {
                not_shown: report.captured.saturating_sub(shown),
                captured: report.captured,
                redirects: report.redirects,
                flagged: report.flagged,
                moved: report.moved.as_ref().map(ToString::to_string),
                lost: report.lost,
                capped: report.ending == Ending::Capped,
                pattern: submission.pattern,
            }));
        }
        Ok(CrawlOutcome::Cancelled) => {
            let _ = done.send(Err(ControlError::new(
                ErrorCode::Cancelled,
                if *signal.borrow() == owc_crawl::Signal::Cancel {
                    "stopped watching; saved crawls continue"
                } else {
                    "peer is stopping"
                },
            )));
        }
        Err(error) => {
            let message = error.to_string();
            if crawl_store.is_broken() {
                let _ = done.send(Err(ControlError::new(
                    ErrorCode::StorageFailed,
                    message.clone(),
                )));
                let _ = fatal_tx.send(message);
            } else {
                let code = ErrorCode::Internal;
                report_failure(
                    submission.multiple_crawls,
                    submission.pattern,
                    progress,
                    done,
                    ControlError::new(code, message),
                )
                .await;
            }
        }
    }
}

async fn report_failure(
    multiple_crawls: bool,
    pattern: String,
    progress: mpsc::Sender<Result<Response, ControlError>>,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    mut error: ControlError,
) {
    if multiple_crawls {
        error.message = format!("crawl for {pattern}: {}", error.message);
        let _ = progress.send(Err(error)).await;
    } else {
        let _ = done.send(Err(error));
    }
}

async fn write_bounded(
    writer: &mut (impl AsyncWrite + Unpin),
    response: &Response,
    limit: Duration,
) -> bool {
    matches!(
        timeout(limit, write_frame(writer, response)).await,
        Ok(Ok(()))
    )
}

async fn handle_connection(mut stream: ControlStream, ctx: ConnectionContext) {
    let ConnectionContext {
        discovery,
        active_crawls,
        progress_capacity,
        write_timeout,
        stop_tx,
        crawl_req_tx,
        readers,
        crawl_store,
        peer_id,
        doctor,
        folder,
        browsers,
        shutdown_browser,
    } = ctx;
    let mut checked = false;
    let request = loop {
        let request: Request = match timeout(
            REQUEST_TIMEOUT,
            read_frame_with_limit(&mut stream, MAX_REQUEST_FRAME_BYTES),
        )
        .await
        {
            Ok(Ok(Some(request))) => request,
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(error)) => {
                let _ = write_bounded(
                    &mut stream,
                    &Response::error(ErrorCode::InvalidRequest, error.to_string()),
                    write_timeout,
                )
                .await;
                return;
            }
        };

        if request.version != PROTOCOL_VERSION {
            let message = format!(
                "unsupported control protocol version {}; peer speaks version {PROTOCOL_VERSION}",
                request.version
            );
            let response = Response::error(ErrorCode::IncompatibleVersion, message);
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
            return;
        }

        let check = request.command == owc_control::protocol::COMMAND_CHECK_TARGET;
        if !check && request.command != COMMAND_STATUS {
            break request;
        }
        if checked {
            return;
        }
        let count = active_crawls.lock().unwrap().len() as u32;
        let mut info = discovery.status(count);
        info.connections = discovery.connections().await;
        if !check {
            info.damaged_files = crawl_store.with_store(|store| store.damaged_files());
            info.damaged_files
                .extend(discovery.running_peer.damaged_checkpoints());
            info.damaged_files.extend(
                discovery
                    .running_peer
                    .damaged_lists()
                    .map(|detail| (String::new(), detail)),
            );
        }
        if !write_bounded(&mut stream, &Response::status(info), write_timeout).await || !check {
            return;
        }
        checked = true;
    };
    if matches!(request.command, COMMAND_SQL | COMMAND_CRAWL | COMMAND_QUERY) {
        let _ = timeout(
            FIRST_BROWSER_CHECK,
            discovery.running_peer.first_browser_check(),
        )
        .await;
        if let Some(lock) = discovery.running_peer.peer_lock() {
            let _ = write_bounded(
                &mut stream,
                &Response::error(ErrorCode::Incomplete, lock.refusal()),
                write_timeout,
            )
            .await;
            return;
        }
        if !discovery.running_peer.renders_pages() {
            let refusal = discovery.running_peer.lock_refusal();
            let _ = write_bounded(
                &mut stream,
                &Response::error(ErrorCode::Incomplete, refusal),
                write_timeout,
            )
            .await;
            return;
        }
    }
    if matches!(
        (request.command, &request.fleet),
        (14..=16, _)
            | (
                owc_control::protocol::COMMAND_FLEET,
                Some(owc_control::fleet::Operation::Leave)
            )
    ) {
        let response = Response::error(
            ErrorCode::IncompatibleVersion,
            "Update this client and restart the peer.",
        );
        let _ = write_bounded(&mut stream, &response, write_timeout).await;
        return;
    }
    match request.command {
        COMMAND_BROWSER_SANDBOX => {
            let response = match request.allow_no_sandbox {
                Some(allow) => {
                    let updated = {
                        let browsers = browsers.clone();
                        tokio::task::spawn_blocking(move || browsers.set_allow_no_sandbox(allow))
                            .await
                    };
                    match updated {
                        Ok(Ok(())) => {
                            if !allow {
                                let _ = timeout(Duration::from_secs(7), (shutdown_browser)()).await;
                            }
                            discovery
                                .running_peer
                                .browser
                                .send_modify(|check| check.allow_no_sandbox = allow);
                            discovery.running_peer.browser_recheck.notify_one();
                            Response::browser_sandbox(discovery.running_peer.browser_check())
                        }
                        Ok(Err(error)) => {
                            Response::error(ErrorCode::StorageFailed, format!("{error:#}"))
                        }
                        Err(error) => Response::error(ErrorCode::Internal, error.to_string()),
                    }
                }
                None => {
                    Response::error(ErrorCode::InvalidRequest, "missing browser sandbox setting")
                }
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_BROWSER_REINSTALL => {
            let _ = timeout(Duration::from_secs(7), (shutdown_browser)()).await;
            let response = match browsers.force_reinstall().await {
                Ok(_) => {
                    discovery.running_peer.browser_recheck.notify_one();
                    Response::browser_reinstall(discovery.running_peer.browser_check())
                }
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "browser reinstall failed");
                    Response::error(
                        ErrorCode::StorageFailed,
                        "Could not install the browser. Check your internet connection and free disk space, then try again.",
                    )
                }
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_REPORTS => {
            let mut response = Response::reports(discovery.running_peer.network_view());
            response.browser = Some(discovery.running_peer.browser_check());
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_FLEET | owc_control::protocol::COMMAND_HANDOVER => {
            if request.command == owc_control::protocol::COMMAND_HANDOVER {
                if !matches!(request.fleet, Some(owc_control::fleet::Operation::Leave)) {
                    let _ = write_bounded(
                        &mut stream,
                        &Response::fleet(owc_control::fleet::Reply::Rejected),
                        write_timeout,
                    )
                    .await;
                    return;
                }
                if !write_bounded(&mut stream, &Response::handover(), write_timeout).await {
                    return;
                }
            }
            let (mut reader, mut writer) = tokio::io::split(&mut stream);
            use owc_control::fleet::{Operation, Reply};
            let reply = match (request.peer_id.and_then(|s| s.parse().ok()), request.fleet) {
                (Some(id), Some(Operation::Leave)) => {
                    match discovery.running_peer.leave(id).await {
                        Ok(mut leaving) => loop {
                            let Ok(Some(action)) = read_frame_with_limit(&mut reader, 1024).await
                            else {
                                return;
                            };
                            let mut reply = leaving.request_on(action, reader.read(&mut [0])).await;
                            if let Reply::Deleting(_, announced) = &mut reply {
                                *announced = leaving.announce().await;
                            }
                            let more = matches!(reply, Reply::Details(_));
                            if !write_bounded(&mut writer, &Response::fleet(reply), write_timeout)
                                .await
                                || !more
                            {
                                return;
                            }
                        },
                        Err(reply) => reply,
                    }
                }
                (Some(id), Some(operation)) => {
                    let Some(reply) =
                        unless_hung_up(&mut reader, discovery.running_peer.manage(id, operation))
                            .await
                    else {
                        return;
                    };
                    reply
                }
                _ => Reply::Rejected,
            };
            let _ = write_bounded(&mut writer, &Response::fleet(reply), write_timeout).await;
        }
        COMMAND_DOCTOR => {
            let (mut reader, mut writer) = tokio::io::split(&mut stream);
            let examining = async {
                let response = match doctor.try_lock_owned() {
                    Err(_) => Response::error(
                        ErrorCode::InvalidRequest,
                        "another check is still running; try again when it finishes",
                    ),
                    Ok(one) => match crate::doctor::examine(
                        peer_id.to_string(),
                        crawl_store,
                        Arc::clone(&discovery.running_peer),
                        readers,
                        one,
                    )
                    .await
                    {
                        Ok(report) => Response::doctor(report),
                        Err(error) => Response::error(ErrorCode::Internal, error),
                    },
                };
                write_bounded(&mut writer, &response, write_timeout).await
            };
            let _ = unless_hung_up(&mut reader, examining).await;
        }
        COMMAND_LOGS => {
            let at_least = match request.log_level.as_deref() {
                None => Ok(tracing::Level::TRACE),
                Some(level) => level.parse::<tracing::Level>().map_err(|_| level),
            };
            let response = match (request.logs, at_least) {
                (_, Err(level)) => Response::error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "unknown log level {level:?}; use one of {}",
                        owc_control::LOG_LEVELS.join(", ")
                    ),
                ),
                (Some(limit @ 1..=MAX_LOG_ENTRIES), Ok(at_least)) => {
                    match tokio::task::spawn_blocking(move || {
                        owc_logs::recent(&folder, usize::from(limit), at_least)
                    })
                    .await
                    {
                        Ok(Ok(entries)) => Response::logs(RecentLogs {
                            peer_id: peer_id.to_string(),
                            entries: entries
                                .into_iter()
                                .map(|entry| LogEntry {
                                    id: entry.id,
                                    line: entry.line,
                                })
                                .collect(),
                        }),
                        Ok(Err(error)) => Response::error(
                            ErrorCode::StorageFailed,
                            format!("reading logs: {error}"),
                        ),
                        Err(error) => Response::error(ErrorCode::Internal, error.to_string()),
                    }
                }
                _ => Response::error(
                    ErrorCode::InvalidRequest,
                    format!("ask for 1 to {MAX_LOG_ENTRIES} log entries"),
                ),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_REMOVE => {
            let response = if discovery.is_solo() {
                Response::error(ErrorCode::InvalidRequest, SOLO_REFUSAL)
            } else {
                match request.peer_id.and_then(|id| id.parse().ok()) {
                    Some(id) if id == discovery.running_peer.fleets.own.peer => Response::error(
                        ErrorCode::InvalidRequest,
                        "Use owc peer delete on this computer.",
                    ),
                    Some(id) => match discovery.running_peer.fleets.remove(id) {
                        Ok(()) => {
                            tracing::info!(peer = %id, "peer removed from the fleet");
                            Response::removed()
                        }
                        Err(e) => Response::error(ErrorCode::InvalidRequest, e.to_string()),
                    },
                    None => Response::error(ErrorCode::InvalidRequest, "invalid peer ID"),
                }
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_INVITE => {
            let response = if discovery.is_solo() {
                Response::error(ErrorCode::InvalidRequest, SOLO_REFUSAL)
            } else if discovery.is_removed() {
                Response::error(
                    ErrorCode::InvalidRequest,
                    "Not a current member of this network.",
                )
            } else if let Some(Err(error)) = request.network_name.map(|name| discovery.rename(name))
            {
                Response::error(ErrorCode::InvalidRequest, error)
            } else {
                Response::invitation(discovery.invite())
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SQL => {
            let (mut reader, mut writer) = tokio::io::split(&mut stream);
            let answering =
                send_answer(&mut writer, &discovery.running_peer, request.sql, &readers);
            let _ = unless_hung_up(&mut reader, answering).await;
        }
        COMMAND_QUERY => {
            let (mut reader, mut writer) = tokio::io::split(&mut stream);
            let answering = send_query(
                &mut writer,
                &discovery.running_peer,
                request.query,
                request.query_limit,
                &readers,
                write_timeout,
            );
            let _ = unless_hung_up(&mut reader, answering).await;
        }
        COMMAND_STOP => {
            let _ = stop_tx.send(stream);
        }
        COMMAND_LIST_VIEWS => {
            let response = match discovery.running_peer.list_views().await {
                Ok(views) => Response::views(views),
                Err(e) => Response::error(e.error_code(), e.to_string()),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SAVE_VIEW => {
            let response = match request.save_view {
                Some(save) => {
                    let (dry_run, name) = (save.dry_run, save.name.clone());
                    match discovery.running_peer.save_view(save).await {
                        Ok(view) => {
                            if !dry_run {
                                tracing::info!(view = %name, "view saved");
                            }
                            Response::view(view)
                        }
                        Err(e) => Response::error(e.error_code(), e.to_string()),
                    }
                }
                None => Response::error(ErrorCode::InvalidRequest, "missing view payload"),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_DELETE_VIEW => {
            let response = match request.delete_view {
                Some(delete) => match discovery.running_peer.delete_view(delete).await {
                    Ok(deleted) => {
                        tracing::info!(views = deleted.join(", "), "views deleted");
                        Response::views_deleted(deleted)
                    }
                    Err(e) => Response::error(e.error_code(), e.to_string()),
                },
                None => Response::error(ErrorCode::InvalidRequest, "missing view payload"),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_LIST_CRAWLS => {
            let response = match discovery.running_peer.list_crawls().await {
                Ok(entries) => Response::crawls(entries),
                Err(e) => Response::error(ErrorCode::Internal, e.to_string()),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_CRAWL_STATUS => {
            let key = request.crawl.as_deref().unwrap_or_default();
            let result = discovery.running_peer.crawl_status(key).await;
            let response = match result {
                Ok(status) => Response::crawl_status(status),
                Err(e) => Response::error(
                    e.downcast_ref::<ControlError>()
                        .map_or(ErrorCode::InvalidRequest, ControlError::error_code),
                    e.to_string(),
                ),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_CRAWL => {
            let crawls = match crawl_requests(request.crawls) {
                Ok(crawls) => crawls,
                Err(error) => {
                    let _ = write_bounded(
                        &mut stream,
                        &Response::error(ErrorCode::InvalidRequest, error),
                        write_timeout,
                    )
                    .await;
                    return;
                }
            };
            let (progress_tx, mut progress_rx) = mpsc::channel(progress_capacity.max(1));
            let (done_tx, mut done_rx) = mpsc::unbounded_channel();
            let (signal, _) = watch::channel(owc_crawl::Signal::Running);
            let multiple_crawls = crawls.len() > 1;
            for (pattern, crawl_request) in crawls {
                let submitted = crawl_req_tx.send(CrawlSubmission {
                    pattern,
                    request: crawl_request,
                    multiple_crawls,
                    progress: progress_tx.clone(),
                    done: done_tx.clone(),
                    signal: signal.clone(),
                });
                if submitted.is_err() {
                    let _ = write_bounded(
                        &mut stream,
                        &Response::error(ErrorCode::Cancelled, "peer is stopping"),
                        write_timeout,
                    )
                    .await;
                    return;
                }
            }
            drop(progress_tx);
            drop(done_tx);

            let mut listening = true;
            loop {
                let next = tokio::select! {
                    biased;
                    byte = stream.read_u8(), if listening => {
                        listening = false;
                        if matches!(byte, Ok(owc_control::protocol::CANCEL_CRAWLS)) {
                            signal.send_replace(owc_crawl::Signal::Cancel);
                        } else {
                            return;
                        }
                        continue;
                    }
                    event = progress_rx.recv() => event,
                };
                let Some(event) = next else {
                    break;
                };
                let response = event.unwrap_or_else(Response::crawl_failed);
                if write_frame(&mut stream, &response).await.is_err() {
                    return;
                }
            }

            while let Some(result) = done_rx.recv().await {
                let response = match result {
                    Ok(report) => Response::crawl_done(report),
                    Err(error) => Response::error(error.error_code(), error.message),
                };
                if write_frame(&mut stream, &response).await.is_err() {
                    return;
                }
            }
        }
        other => {
            let _ = write_bounded(
                &mut stream,
                &Response::error(
                    ErrorCode::UnknownCommand,
                    format!("unknown command {other}"),
                ),
                write_timeout,
            )
            .await;
        }
    }
}

async fn unless_hung_up<T>(
    stream: &mut (impl AsyncRead + Unpin),
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut byte = [0u8; 1];
    tokio::select! {
        biased;
        _ = stream.read(&mut byte) => None,
        done = work => Some(done),
    }
}

fn value_of(value: owc_sql::Value) -> Value {
    match value {
        owc_sql::Value::Null => Value::Null,
        owc_sql::Value::Integer(number) => Value::Integer(number),
        owc_sql::Value::Float(number) => Value::Float(number),
        owc_sql::Value::Boolean(truth) => Value::Boolean(truth),
        owc_sql::Value::Text(text) => Value::Text(text),
    }
}

async fn send_query(
    writer: &mut (impl AsyncWrite + Unpin),
    peer: &crate::running_peer::RunningPeer,
    input: Option<String>,
    limit: Option<u32>,
    readers: &Arc<Readers>,
    write_timeout: Duration,
) {
    let response = match run_query(peer, input, limit, readers).await {
        Ok(reply) => Response::query(reply),
        Err(refusal) => Response::error(ErrorCode::InvalidRequest, refusal),
    };
    let _ = write_bounded(writer, &response, write_timeout).await;
}

async fn run_query(
    peer: &crate::running_peer::RunningPeer,
    input: Option<String>,
    limit: Option<u32>,
    readers: &Arc<Readers>,
) -> Result<owc_control::QueryReply, String> {
    let input = input.ok_or_else(|| "missing query".to_owned())?;
    let compiled = crate::query::compile_omnibox(&input, limit)?;
    let limits = peer.query_limits()?;
    let deadline = tokio::time::Instant::now() + limits.time;
    crate::query::answer(&compiled, |sql| async move {
        whole_answer(peer, &sql, readers, limits, deadline).await
    })
    .await
}

async fn whole_answer(
    peer: &crate::running_peer::RunningPeer,
    sql: &str,
    readers: &Arc<Readers>,
    limits: QueryLimits,
    deadline: tokio::time::Instant,
) -> Result<(Vec<Vec<owc_sql::Value>>, owc_control::QueryStatus), String> {
    let mut running = peer.sql(sql, readers, limits).await?;
    loop {
        let holders = matches!(running.status, owc_control::QueryStatus::Holders { .. });
        let result = tokio::time::timeout_at(deadline, collect_query_rows(&mut running))
            .await
            .unwrap_or_else(|_| Err(limits.time_exceeded()));
        match result {
            Ok(rows) => {
                running.finish(&Ok(()));
                return Ok((rows, running.status.clone()));
            }
            Err(error) => {
                if holders {
                    running = running.restart(peer, sql, readers, limits, error).await?;
                    continue;
                }
                running.finish(&Err(Some(error.clone())));
                return Err(error);
            }
        }
    }
}

async fn collect_query_rows(
    running: &mut crate::running_peer::Running,
) -> Result<Vec<Vec<owc_sql::Value>>, String> {
    let mut rows = Vec::new();
    while let Some(batch) = running.next_rows().await? {
        rows.extend(batch);
    }
    Ok(rows)
}

async fn send_answer(
    writer: &mut (impl AsyncWrite + Unpin),
    peer: &crate::running_peer::RunningPeer,
    sql: Option<String>,
    readers: &Arc<Readers>,
) {
    let last = match send_rows(writer, peer, sql, readers).await {
        Ok(status) => Response::answer_done(status),
        Err(Some(refusal)) => Response::error(ErrorCode::InvalidRequest, refusal),
        Err(None) => return,
    };
    let _ = write_frame(writer, &last).await;
}

async fn send_rows(
    writer: &mut (impl AsyncWrite + Unpin),
    peer: &crate::running_peer::RunningPeer,
    sql: Option<String>,
    readers: &Arc<Readers>,
) -> Result<owc_control::QueryStatus, Option<String>> {
    let sql = sql.ok_or_else(|| "missing sql".to_owned())?;
    let limits = peer.query_limits()?;
    let deadline = tokio::time::Instant::now() + limits.time;
    let mut running = peer.sql(&sql, readers, limits).await?;
    loop {
        let holders = matches!(running.status, owc_control::QueryStatus::Holders { .. });
        let result = tokio::time::timeout_at(deadline, frame_rows(writer, &mut running, limits))
            .await
            .unwrap_or_else(|_| Err(Some(limits.time_exceeded())))
            .map_err(|error: Option<String>| {
                error.map(|mut message| {
                    if !message.ends_with("discard partial rows") {
                        message.push_str("; discard partial rows");
                    }
                    message
                })
            });
        if holders && let Err(Some(error)) = result {
            running = running.restart(peer, &sql, readers, limits, error).await?;
            continue;
        }
        running.finish(&result);
        return result.map(|()| running.status);
    }
}

async fn frame_rows(
    writer: &mut (impl AsyncWrite + Unpin),
    running: &mut crate::running_peer::Running,
    limits: QueryLimits,
) -> Result<(), Option<String>> {
    let mut buffered = Vec::new();
    let mut framer = Framer::new(running.answer.columns.clone(), limits)?;
    while let Some(rows) = running.next_rows().await? {
        for row in rows {
            if let Some(frame) = framer.push(row.into_iter().map(value_of).collect())? {
                if matches!(running.status, owc_control::QueryStatus::Holders { .. }) {
                    write_frame(&mut buffered, &frame).await.map_err(|_| None)?;
                    if buffered.len() > limits.output {
                        return Err(Some(limits.output_exceeded()));
                    }
                } else {
                    write_frame(writer, &frame).await.map_err(|_| None)?;
                }
            }
        }
    }
    if !buffered.is_empty() {
        writer.write_all(&buffered).await.map_err(|_| None)?;
    }
    if let Some(frame) = framer.finish() {
        write_frame(writer, &frame).await.map_err(|_| None)?;
    }
    Ok(())
}

fn answer_frame(columns: &[String], rows: Vec<Vec<Value>>) -> Response {
    Response::answer(QueryAnswer {
        columns: columns.to_vec(),
        rows,
    })
}

struct ByteCount(usize);

impl minicbor::encode::Write for ByteCount {
    type Error = std::convert::Infallible;

    fn write_all(&mut self, buf: &[u8]) -> Result<(), Self::Error> {
        self.0 += buf.len();
        Ok(())
    }
}

fn encoded_len(value: &impl minicbor::Encode<()>) -> usize {
    let mut count = ByteCount(0);
    minicbor::encode(value, &mut count).map_or(usize::MAX, |()| count.0)
}

fn array_header_len(items: usize) -> usize {
    match items {
        0..24 => 1,
        24..256 => 2,
        256..65_536 => 3,
        _ if u32::try_from(items).is_ok() => 5,
        _ => 9,
    }
}

const TARGET_FRAME_BYTES: usize = 1024 * 1024;

struct Framer {
    columns: Vec<String>,
    without_rows: usize,
    rows: Vec<Vec<Value>>,
    rows_len: usize,
    sent_any: bool,
    limits: QueryLimits,
    answered: usize,
}

impl Framer {
    fn new(columns: Vec<String>, limits: QueryLimits) -> Result<Framer, String> {
        let empty = encoded_len(&answer_frame(&columns, Vec::new()));
        if empty > MAX_FRAME_BYTES {
            return Err(format!(
                "the column names need {empty} bytes, more than the {MAX_FRAME_BYTES} a peer sends at once; narrow the query"
            ));
        }
        Ok(Framer {
            columns,
            without_rows: empty - array_header_len(0),
            rows: Vec::new(),
            rows_len: 0,
            sent_any: false,
            limits,
            answered: 0,
        })
    }

    fn frame_len(&self, rows: usize, rows_len: usize) -> usize {
        self.without_rows + array_header_len(rows) + rows_len
    }

    fn push(&mut self, row: Vec<Value>) -> Result<Option<Response>, String> {
        let size = encoded_len(&row);
        self.answered += size;
        if self.answered > self.limits.output {
            return Err(self.limits.output_exceeded());
        }
        let alone = self.frame_len(1, size);
        if alone > MAX_FRAME_BYTES {
            return Err(format!(
                "one row needs a frame of {alone} bytes, more than the {MAX_FRAME_BYTES} a peer sends at once; narrow the query"
            ));
        }
        let full = !self.rows.is_empty()
            && self.frame_len(self.rows.len() + 1, self.rows_len + size) > TARGET_FRAME_BYTES;
        let frame = full.then(|| self.flush());
        self.rows_len += size;
        self.rows.push(row);
        Ok(frame)
    }

    fn flush(&mut self) -> Response {
        self.rows_len = 0;
        self.sent_any = true;
        answer_frame(&self.columns, std::mem::take(&mut self.rows))
    }

    fn finish(mut self) -> Option<Response> {
        (!self.rows.is_empty() || !self.sent_any).then(|| self.flush())
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    #[cfg(unix)]
    use tokio::net::UnixStream;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_query_is_dropped_when_its_client_hangs_up() {
        let (mut peer_side, client_side) = UnixStream::pair().unwrap();
        let (running, dropped) = tokio::sync::oneshot::channel::<()>();
        let query = async move {
            let _running = running;
            std::future::pending::<()>().await
        };
        let waiting = tokio::spawn(async move { unless_hung_up(&mut peer_side, query).await });
        drop(client_side);
        timeout(Duration::from_secs(5), dropped)
            .await
            .expect("the query was still running after its client hung up")
            .unwrap_err();
        assert_eq!(waiting.await.unwrap(), None);
    }

    fn framed(columns: &[String], rows: Vec<Vec<Value>>) -> Result<Vec<Response>, String> {
        let mut framer = Framer::new(columns.to_vec(), QueryLimits::of_this_machine().unwrap())?;
        let mut frames = Vec::new();
        for row in rows {
            frames.extend(framer.push(row)?);
        }
        frames.extend(framer.finish());
        Ok(frames)
    }

    #[test]
    fn an_answer_is_split_into_frames_that_each_fit() {
        let columns = vec!["n".to_owned(), "text".to_owned()];
        let rows: Vec<Vec<Value>> = (0..400_000)
            .map(|n| vec![Value::Integer(n), Value::Text(String::new())])
            .collect();
        let frames = framed(&columns, rows.clone()).unwrap();
        assert!(frames.len() > 1);
        let mut received = Vec::new();
        for frame in &frames {
            assert!(encoded_len(frame) <= TARGET_FRAME_BYTES);
            let answer = frame.answer.as_ref().unwrap();
            assert_eq!(answer.columns, columns);
            received.extend(answer.rows.clone());
        }
        assert_eq!(received, rows);

        let empty = framed(&columns, Vec::new()).unwrap();
        assert_eq!(empty, vec![answer_frame(&columns, Vec::new())]);
    }

    #[test]
    fn a_row_is_refused_only_when_its_frame_would_not_fit() {
        let columns = vec!["x".to_owned()];
        let text_len = |len: usize| {
            encoded_len(&answer_frame(
                &columns,
                vec![vec![Value::Text("x".repeat(len))]],
            ))
        };
        let fits = MAX_FRAME_BYTES - (text_len(70_000) - 70_000);
        assert_eq!(text_len(fits), MAX_FRAME_BYTES);
        let row = |len: usize| vec![vec![Value::Text("x".repeat(len))]];
        assert_eq!(framed(&columns, row(fits)).unwrap().len(), 1);
        assert!(framed(&columns, row(fits + 1)).is_err());

        let big = vec![
            vec![Value::Text("a".to_owned())],
            vec![Value::Text("x".repeat(TARGET_FRAME_BYTES + 1024))],
            vec![Value::Text("b".to_owned())],
        ];
        let frames = framed(&columns, big.clone()).unwrap();
        assert_eq!(frames.len(), 3);
        let received: Vec<Vec<Value>> = frames
            .into_iter()
            .flat_map(|frame| frame.answer.unwrap().rows)
            .collect();
        assert_eq!(received, big);

        let expanded_max = "€".repeat(24 * 1024 * 1024);
        assert_eq!(
            framed(&columns, vec![vec![Value::Text(expanded_max)]])
                .unwrap()
                .len(),
            1
        );

        let wide = vec!["c".repeat(MAX_FRAME_BYTES)];
        assert!(Framer::new(wide, QueryLimits::of_this_machine().unwrap()).is_err());
    }

    #[test]
    fn an_answer_stops_once_it_is_more_than_the_output_limit() {
        let row = vec![Value::Text("x".repeat(1000))];
        let limits = QueryLimits {
            output: 3 * encoded_len(&row),
            ..QueryLimits::of_this_machine().unwrap()
        };
        let mut framer = Framer::new(vec!["x".to_owned()], limits).unwrap();
        for _ in 0..3 {
            assert!(framer.push(row.clone()).is_ok());
        }
        assert_eq!(framer.push(row), Err(limits.output_exceeded()));
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_failed_crawl_reaches_the_client_before_another_sites_loan_expires() {
        use owc_control::{Client, CrawlArgs};
        let (mut peer, client) = UnixStream::pair().unwrap();
        let client: ControlStream = client.into();
        let (progress, mut events) = mpsc::channel(2);
        let (done, _reports) = mpsc::unbounded_channel();
        let start = tokio::time::Instant::now();
        let server = async {
            let _: Request = owc_control::read_frame(&mut peer).await.unwrap().unwrap();
            let error = timeout(Duration::from_secs(5), std::future::pending::<()>())
                .await
                .unwrap_err();
            report_failure(
                true,
                "other.test".into(),
                progress.clone(),
                done,
                ControlError::new(ErrorCode::Internal, error.to_string()),
            )
            .await;
            let failure = events.recv().await.unwrap().unwrap_err();
            write_frame(&mut peer, &Response::crawl_failed(failure))
                .await
                .unwrap();
            tokio::time::sleep_until(start + Duration::from_secs(40)).await;
            drop(progress);
            write_frame(
                &mut peer,
                &Response::crawl_done(CrawlReport {
                    not_shown: 0,
                    pattern: "status.test".into(),
                    captured: 1,
                    redirects: 0,
                    flagged: 0,
                    moved: None,
                    lost: false,
                    capped: false,
                }),
            )
            .await
            .unwrap();
        };
        let mut seen = Vec::new();
        let mut finished = false;
        let args = ["other.test", "status.test"].map(|name| CrawlArgs {
            pattern: name.to_owned(),
            from: None,
            limit: Some(1),
        });
        let client = Client::from_stream(client).crawls_with_updates_until(
            args.into(),
            |_| {},
            |report| finished = report.captured == 1,
            |_| {},
            |err| seen.push((start.elapsed().as_secs(), err.message.clone())),
            std::future::pending(),
        );
        let (_, result) = timeout(Duration::from_secs(50), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        assert!(result.is_err() && finished);
        assert_eq!(
            seen,
            [(5, "crawl for other.test: deadline has elapsed".into())]
        );
    }
}
