use crate::replication::management::ActiveCrawls;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use owc_control::{
    COMMAND_CRAWL, COMMAND_DOCTOR, COMMAND_INVITE, COMMAND_LOGS, COMMAND_SQL, COMMAND_STATUS,
    COMMAND_STOP, CaptureEvent, ControlError, ControlListener, CrawlReport, ErrorCode, LogEntry,
    MAX_FRAME_BYTES, MAX_LOG_ENTRIES, MAX_REQUEST_FRAME_BYTES, PROTOCOL_VERSION, QueryAnswer,
    RecentLogs, Request, Response, Value, read_frame_with_limit, write_frame,
};
use owc_crawl::{CrawlOutcome, CrawlRequest, CrawlStore, Ending, archival::Archival, crawl_shared};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_logs::{Line, Logs};
use owc_parse::ParseProgram;
use owc_query::QueryLimits;
use owc_store::{Readers, RowsBuilder, RowsPolicy};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::format::{capture_event, crawl_requests};
use crate::{discovery::Discovery, network::Membership};

pub const DEFAULT_PROGRESS_CAPACITY: usize = 256;
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub progress_capacity: usize,
    pub write_timeout: Duration,
}

impl Default for DaemonOptions {
    fn default() -> DaemonOptions {
        DaemonOptions {
            progress_capacity: DEFAULT_PROGRESS_CAPACITY,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        }
    }
}

#[derive(Clone)]
struct ConnectionContext {
    discovery: Arc<Discovery>,
    active_crawls: ActiveCrawls,
    progress_capacity: usize,
    write_timeout: Duration,
    stop_tx: mpsc::UnboundedSender<UnixStream>,
    crawl_req_tx: mpsc::UnboundedSender<CrawlSubmission>,
    readers: Arc<Readers>,
    crawl_store: Arc<CrawlStore>,
    peer_id: Arc<str>,
    doctor: Arc<tokio::sync::Mutex<()>>,
    folder: Arc<PathBuf>,
}

struct CrawlSubmission {
    pattern: String,
    request: CrawlRequest,
    progress: mpsc::Sender<Result<CaptureEvent, ControlError>>,
    wants: bool,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    drop_subscriber: Arc<watch::Sender<bool>>,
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
    program: ParseProgram,
    shutdown: F,
) -> Result<(), String>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
    F: Future<Output = ()>,
{
    serve_with_options(data, fetcher, program, DaemonOptions::default(), shutdown).await
}

pub async fn serve_with_options<L, C, F>(
    data: PathBuf,
    fetcher: Fetcher<L, C>,
    program: ParseProgram,
    options: DaemonOptions,
    shutdown: F,
) -> Result<(), String>
where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
    F: Future<Output = ()>,
{
    let DaemonOptions {
        progress_capacity,
        write_timeout,
    } = options;
    let (saved, key, mut store) = Membership::open_store(&data)?;
    if let Err(error) = owc_crawl::file::CrawlFile::recover(&data, &mut store) {
        eprintln!("owc: clearing completed crawl progress: {error}");
    }
    let peer_id = store.peer().to_string();
    let max_age = saved.network.protection.max_age();
    let discovery = Arc::new(Discovery::start(&data, saved.network, key).await?);
    let logs = Logs::open(&data);
    let started = tokio::time::Instant::now();
    logs.write(Line::new("peer_started").text("peer", &peer_id));
    let listener = match ControlListener::bind(&data) {
        Ok(listener) => listener,
        Err(error) => {
            let error = format!("{}: {error}", data.display());
            close_logs(logs, &peer_id, started, Some(&error)).await;
            return Err(error);
        }
    };
    let readers = Readers::new();
    let rows_builder = RowsBuilder::start_with(
        data.clone(),
        program.clone(),
        Arc::clone(&readers),
        RowsPolicy {
            max_age,
            ..Default::default()
        },
        |error| {
            eprintln!("owc: building rows: {error}");
        },
    );
    store.tell_when_changed(rows_builder.waker());
    let (deadline, mut due) = watch::channel(None);
    let replication = Arc::clone(&discovery.replication);
    store.measure_resources(move || replication.resources());
    let replication = Arc::clone(&discovery.replication);
    store.on_deadline(discovery.follows_pieces(), move |when, open, sealed| {
        deadline.send_replace(when);
        if replication.open.swap(open, Ordering::Relaxed) > open {
            replication.archive_sealed(sealed);
        }
    });
    let crawl_store = Arc::new(
        CrawlStore::new(store, program, Arc::clone(&readers)).with_network(discovery.clone()),
    );
    discovery
        .replication
        .writer
        .set(Arc::downgrade(&crawl_store))
        .unwrap();
    let fetcher = Arc::new(fetcher);
    discovery
        .replication
        .enable_crawling(fetcher.clone(), logs.clone());
    let data = Arc::new(data);
    let active_crawls = discovery.replication.active_crawls.clone();

    let (cancel_tx, cancel_rx) = watch::channel(owc_crawl::Signal::Running);
    let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<UnixStream>();
    let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel::<String>();
    let (crawl_req_tx, mut crawl_req_rx) = mpsc::unbounded_channel::<CrawlSubmission>();

    let mut crawl_tasks = JoinSet::new();
    let mut conn_tasks = JoinSet::new();
    let mut stop_waiters = Vec::new();
    let mut fatal_error = None;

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
    };

    let exchange = discovery.exchange(&data);
    let mut replicate = Box::pin(discovery.replicate());
    let mut reporting = Box::pin(discovery.reporting());
    let mut catch_up = Box::pin(discovery.replication.check_sealed_warcs(logs.clone()));
    let mut sealing = Box::pin(seal_when_due(
        Arc::clone(&crawl_store),
        due.clone(),
        &discovery.replication,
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
            _ = &mut catch_up => unreachable!(),
            result = &mut exchange => {
                fatal_error = Some(match result {
                    Err(error) => format!("contribution exchange stopped: {error}"),
                    Ok(()) => "contribution exchange stopped".into(),
                });
                break;
            }
            _ = &mut shutdown => {
                break;
            }
            Some(stream) = stop_rx.recv() => {
                stop_waiters.push(stream);
                break;
            }
            Some(error) = fatal_rx.recv() => {
                fatal_error = Some(error);
                break;
            }
            Some(submission) = crawl_req_rx.recv() => {
                let fetcher = Arc::clone(&fetcher);
                let crawl_store = Arc::clone(&crawl_store);
                let data = Arc::clone(&data);
                let active_crawls = Arc::clone(&active_crawls);
                let cancel = cancel_rx.clone();
                let fatal_tx = fatal_tx.clone();
                let logs = logs.clone();
                crawl_tasks.spawn(async move {
                    run_crawl_worker(
                        fetcher,
                        crawl_store,
                        data,
                        active_crawls,
                        cancel,
                        fatal_tx,
                        logs,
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

    drop(replicate);
    drop(reporting);
    drop(conn_ctx);
    drop(sealing);
    drop(catch_up);
    crawl_req_rx.close();
    while let Some(submission) = crawl_req_rx.recv().await {
        let _ = submission.done.send(Err(ControlError::new(
            ErrorCode::Cancelled,
            "peer is stopping",
        )));
    }

    let _ = cancel_tx.send(owc_crawl::Signal::Shutdown);
    discovery.shutdown().await;
    while crawl_tasks.join_next().await.is_some() {}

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

    let _ = tokio::task::spawn_blocking(move || drop(rows_builder)).await;
    let remove_result = listener.remove();
    close_logs(logs, &peer_id, started, fatal_error.as_deref()).await;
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
    remove_result.map_err(|error| format!("removing control socket failed: {error}"))
}

async fn seal_when_due(
    store: Arc<CrawlStore>,
    mut due: watch::Receiver<Option<SystemTime>>,
    peer: &crate::replication::Replication,
) -> std::io::Error {
    loop {
        let next = *due.borrow_and_update();
        if let Some(when) = next {
            let wait = when.duration_since(SystemTime::now()).unwrap_or_default();
            tokio::select! {
                _ = due.changed() => continue,
                _ = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
            }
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

async fn close_logs(
    logs: Logs,
    peer_id: &str,
    started: tokio::time::Instant,
    problem: Option<&str>,
) {
    let stopped = Line::new("peer_stopped").text("peer", peer_id);
    let stopped = match problem {
        Some(problem) => stopped.text("problem", problem),
        None => stopped,
    };
    logs.write(stopped.took(started.elapsed()));
    let _ = tokio::task::spawn_blocking(move || logs.close()).await;
}

#[allow(clippy::too_many_arguments)]
async fn run_crawl_worker<L, C>(
    fetcher: Arc<Fetcher<L, C>>,
    crawl_store: Arc<CrawlStore>,
    data: Arc<PathBuf>,
    active_crawls: ActiveCrawls,
    mut cancel: watch::Receiver<owc_crawl::Signal>,
    fatal_tx: mpsc::UnboundedSender<String>,
    logs: Logs,
    submission: CrawlSubmission,
) where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
{
    let _active = ActiveCrawl::enter(active_crawls, &submission.pattern);
    let mut progress = Some(submission.progress);
    let mut done = Some(submission.done);
    let mut drop_subscriber = Some(submission.drop_subscriber);
    let signal = submission.signal;
    let crawl = crawl_shared(
        &fetcher,
        &crawl_store,
        &data,
        &submission.request,
        signal.subscribe(),
        &logs,
        |capture| {
            let Some(sender) = progress.as_ref() else {
                return;
            };
            if sender.try_send(Ok(capture_event(capture))).is_err() {
                progress = None;
                done = None;
                if let Some(notify) = drop_subscriber.take() {
                    let _ = notify.send(true);
                }
            }
        },
    );
    let result = {
        tokio::pin!(crawl);
        tokio::select! {
            result = &mut crawl => result,
            _ = cancel.changed() => {
                signal.send_if_modified(|s| {
                    if *s != owc_crawl::Signal::Running { return false; }
                    *s = owc_crawl::Signal::Shutdown;
                    true
                });
                crawl.await
            }
        }
    };

    match result {
        Ok(CrawlOutcome::Finished(report)) => {
            if let Some(done) = done {
                let _ = done.send(Ok(CrawlReport {
                    crawl: report.crawl,
                    captured: report.captured,
                    capped: report.ending == Ending::Capped,
                    carried_on: report.carried_on,
                    pattern: submission.pattern,
                }));
            }
        }
        Ok(CrawlOutcome::Cancelled) => {
            if let Some(done) = done {
                let _ = done.send(Err(ControlError::new(
                    ErrorCode::Cancelled,
                    if *signal.borrow() == owc_crawl::Signal::Cancel {
                        "crawl cancelled"
                    } else {
                        "peer is stopping"
                    },
                )));
            }
        }
        Err(error) => {
            let message = error.to_string();
            if crawl_store.is_broken() {
                if let Some(done) = done {
                    let _ = done.send(Err(ControlError::new(
                        ErrorCode::StorageFailed,
                        message.clone(),
                    )));
                }
                let _ = fatal_tx.send(message);
            } else if let Some(done) = done {
                let code = if error
                    .get_ref()
                    .is_some_and(|e| e.is::<owc_crawl::archival::ArchiveError>())
                {
                    ErrorCode::StorageFailed
                } else {
                    ErrorCode::Internal
                };
                report_failure(
                    submission.wants,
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
    wants: bool,
    pattern: String,
    progress: Option<mpsc::Sender<Result<CaptureEvent, ControlError>>>,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    mut error: ControlError,
) {
    if wants && let Some(progress) = progress {
        error.message = format!("want for {pattern}: {}", error.message);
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

async fn wait_dropped(rx: &mut watch::Receiver<bool>) -> bool {
    rx.wait_for(|dropped| *dropped).await.is_ok()
}

async fn handle_connection(mut stream: UnixStream, ctx: ConnectionContext) {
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
        let info = discovery.status(active_crawls.lock().unwrap().len() as u32);
        if !write_bounded(&mut stream, &Response::status(info), write_timeout).await || !check {
            return;
        }
        checked = true;
    };
    match request.command {
        owc_control::protocol::COMMAND_REPORTS => {
            let response = Response::reports(discovery.replication.network_view());
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_PARSED => {
            let (mut reader, mut writer) = stream.split();
            let lookup = async {
                let response = match request.parsed {
                    None => Response::error(ErrorCode::InvalidRequest, "missing parsed selection"),
                    Some((selection, local)) => {
                        match discovery.replication.parsed(selection, local).await {
                            Ok(plan) => Response::parsed(plan),
                            Err(error) => {
                                Response::error(ErrorCode::InvalidRequest, error.to_string())
                            }
                        }
                    }
                };
                write_bounded(&mut writer, &response, write_timeout).await
            };
            let _ = unless_hung_up(&mut reader, lookup).await;
        }
        owc_control::protocol::COMMAND_FLEET => {
            let (mut reader, mut writer) = stream.split();
            let result = async {
                let reply = match (request.peer_id.and_then(|s| s.parse().ok()), request.fleet) {
                    (Some(id), Some(operation)) => {
                        discovery.replication.manage(id, operation).await
                    }
                    _ => owc_control::fleet::Reply::Rejected,
                };
                write_bounded(&mut writer, &Response::fleet(reply), write_timeout).await
            };
            let _ = unless_hung_up(&mut reader, result).await;
        }
        COMMAND_DOCTOR => {
            let (mut reader, mut writer) = stream.split();
            let examining = async {
                let response = match doctor.try_lock_owned() {
                    Err(_) => Response::error(
                        ErrorCode::InvalidRequest,
                        "another check is still running; try again when it finishes",
                    ),
                    Ok(one) => match crate::doctor::examine(
                        peer_id.to_string(),
                        crawl_store,
                        Arc::clone(&discovery.replication),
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
            let response = match request.logs {
                Some(limit @ 1..=MAX_LOG_ENTRIES) => {
                    match tokio::task::spawn_blocking(move || {
                        owc_logs::recent(&folder, usize::from(limit))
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
            let response = match request.peer_id.and_then(|id| id.parse().ok()) {
                Some(id) => match discovery.replication.fleets.remove(id) {
                    Ok(()) => Response::removed(),
                    Err(e) => Response::error(ErrorCode::InvalidRequest, e.to_string()),
                },
                None => Response::error(ErrorCode::InvalidRequest, "invalid peer ID"),
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_INVITE => {
            let _ = write_bounded(
                &mut stream,
                &Response::invitation(discovery.invite()),
                write_timeout,
            )
            .await;
        }
        COMMAND_SQL => {
            let (mut reader, mut writer) = stream.split();
            let answering = send_answer(&mut writer, &discovery.replication, request.sql, &readers);
            let _ = unless_hung_up(&mut reader, answering).await;
        }
        COMMAND_STOP => {
            let _ = stop_tx.send(stream);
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
            let (drop_tx, mut drop_rx) = watch::channel(false);
            let drop_tx = Arc::new(drop_tx);
            let (signal, _) = watch::channel(owc_crawl::Signal::Running);
            let wants = crawls.len() > 1 && discovery.follows_pieces();
            for (pattern, crawl_request) in crawls {
                let submitted = crawl_req_tx.send(CrawlSubmission {
                    pattern,
                    request: crawl_request,
                    wants,
                    progress: progress_tx.clone(),
                    done: done_tx.clone(),
                    drop_subscriber: Arc::clone(&drop_tx),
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

            let mut drop_closed = false;
            let mut listening = true;
            loop {
                let next = tokio::select! {
                    biased;
                    dropped = wait_dropped(&mut drop_rx), if !drop_closed => {
                        if dropped {
                            return;
                        }
                        drop_closed = true;
                        continue;
                    }
                    byte = stream.read_u8(), if listening => {
                        listening = false;
                        if matches!(byte, Ok(owc_control::protocol::CANCEL_CRAWLS)) {
                            signal.send_replace(owc_crawl::Signal::Cancel);
                        }
                        continue;
                    }
                    event = progress_rx.recv() => event,
                };
                let Some(event) = next else {
                    break;
                };
                let response = event.map_or_else(Response::want_failed, Response::capture);
                let written = tokio::select! {
                    biased;
                    dropped = wait_dropped(&mut drop_rx), if !drop_closed => {
                        if dropped {
                            return;
                        }
                        drop_closed = true;
                        write_bounded(&mut stream, &response, write_timeout).await
                    }
                    ok = write_bounded(&mut stream, &response, write_timeout) => ok,
                };
                if !written {
                    return;
                }
            }

            while let Some(result) = done_rx.recv().await {
                let response = match result {
                    Ok(report) => Response::crawl_done(report),
                    Err(error) => Response::error(error.error_code(), error.message),
                };
                if !write_bounded(&mut stream, &response, write_timeout).await {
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
        done = work => Some(done),
        _ = stream.read(&mut byte) => None,
    }
}

fn value_of(value: owc_query::Value) -> Value {
    match value {
        owc_query::Value::Null => Value::Null,
        owc_query::Value::Integer(number) => Value::Integer(number),
        owc_query::Value::Float(number) => Value::Float(number),
        owc_query::Value::Boolean(truth) => Value::Boolean(truth),
        owc_query::Value::Text(text) => Value::Text(text),
    }
}

async fn send_answer(
    writer: &mut (impl AsyncWrite + Unpin),
    peer: &crate::replication::Replication,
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
    peer: &crate::replication::Replication,
    sql: Option<String>,
    readers: &Arc<Readers>,
) -> Result<owc_control::QueryStatus, Option<String>> {
    let sql = sql.ok_or_else(|| "missing sql".to_owned())?;
    let limits = QueryLimits::of_this_machine()?;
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
    running: &mut crate::replication::Running,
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
    use std::io;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::time::Duration;

    use owc_crawl::Pattern;
    use owc_fetcher::{AddressCheck, Limits, Lookup, Pace};

    use super::*;

    struct NoLookup;

    impl Lookup for NoLookup {
        async fn lookup(&self, _name: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9)])
        }
    }

    struct RefuseAll;

    impl AddressCheck for RefuseAll {
        fn allows(&self, _address: SocketAddr) -> bool {
            false
        }
    }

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

    #[tokio::test(start_paused = true)]
    async fn a_failed_want_reaches_the_client_before_another_sites_loan_expires() {
        use owc_control::{Client, CrawlArgs};
        let (mut peer, client) = UnixStream::pair().unwrap();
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
                Some(progress.clone()),
                done,
                ControlError::new(ErrorCode::Internal, error.to_string()),
            )
            .await;
            let failure = events.recv().await.unwrap().unwrap_err();
            write_frame(&mut peer, &Response::want_failed(failure))
                .await
                .unwrap();
            tokio::time::sleep_until(start + owc_crawl::work::SILENCE).await;
            drop(progress);
            write_frame(
                &mut peer,
                &Response::crawl_done(CrawlReport {
                    pattern: "status.test".into(),
                    captured: 1,
                    capped: false,
                    carried_on: false,
                    crawl: String::new(),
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
        let client = Client::from_stream(client).wants_until(
            args.into(),
            |_| {},
            |report| finished = report.captured == 1,
            |err| seen.push((start.elapsed().as_secs(), err.message.clone())),
            std::future::pending(),
        );
        let (_, result) = timeout(Duration::from_secs(130), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        assert!(result.is_err() && finished);
        assert_eq!(
            seen,
            [(5, "want for other.test: deadline has elapsed".into())]
        );
    }

    #[tokio::test]
    async fn slow_subscriber_channel_overflow_drops_subscriber_and_finishes_crawl() {
        let dir = tempfile::Builder::new()
            .prefix("owc")
            .tempdir_in("/tmp")
            .unwrap();
        crate::network::Network::new(None)
            .unwrap()
            .initialise(dir.path())
            .unwrap();
        let store = owc_store::Store::open(dir.path()).unwrap();
        let program = ParseProgram::new("owc", Default::default());
        let crawl_store = Arc::new(CrawlStore::new(store, program, Readers::new()));
        let fetcher = Arc::new(Fetcher::with(
            NoLookup,
            RefuseAll,
            Limits::default(),
            Pace {
                interval: Duration::from_millis(1),
                longest_wait: Duration::from_secs(1),
            },
        ));
        let active_crawls = ActiveCrawls::default();
        let (_cancel_tx, cancel_rx) = watch::channel(owc_crawl::Signal::Running);
        let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel();
        let (progress_tx, mut progress_rx) = mpsc::channel(1);
        let (done_tx, mut done_rx) = mpsc::unbounded_channel();
        let (drop_tx, drop_rx) = watch::channel(false);
        let request = CrawlRequest {
            pattern: Pattern::parse("http://example.test/a/*").unwrap(),
            from: None,
            limit: 5,
        };

        run_crawl_worker(
            fetcher,
            Arc::clone(&crawl_store),
            Arc::new(dir.path().to_path_buf()),
            Arc::clone(&active_crawls),
            cancel_rx,
            fatal_tx,
            Logs::default(),
            CrawlSubmission {
                pattern: "http://example.test/a/*".to_owned(),
                request,
                wants: false,
                progress: progress_tx,
                done: done_tx,
                drop_subscriber: Arc::new(drop_tx),
                signal: watch::channel(owc_crawl::Signal::Running).0,
            },
        )
        .await;

        assert_eq!(active_crawls.lock().unwrap().len() as u32, 0);
        assert!(fatal_rx.try_recv().is_err());
        assert!(progress_rx.recv().await.is_some());
        assert!(progress_rx.recv().await.is_none());
        assert!(done_rx.recv().await.is_none());
        assert!(*drop_rx.borrow());

        let files = owc_crawl::file::CrawlFile::all(dir.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].state, owc_crawl::file::State::Finished);
    }
}
