use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use owc_control::{
    AccessRequestInfo, COMMAND_CALLBACK, COMMAND_CRAWL, COMMAND_FIND_LINES, COMMAND_LIST,
    COMMAND_MEMBER_APPROVE, COMMAND_MEMBER_MAKE_ADMIN, COMMAND_MEMBER_MAKE_OWNER,
    COMMAND_MEMBER_REMOVE, COMMAND_MEMBER_REMOVE_ADMIN, COMMAND_MEMBER_REQUESTS,
    COMMAND_MEMBER_STEP_DOWN, COMMAND_NETWORK_EDIT, COMMAND_NETWORK_SHOW, COMMAND_PUNCH,
    COMMAND_REACH_PEER, COMMAND_RESTART_LIST, COMMAND_SEND_DIRECT, COMMAND_SEND_MESSAGE,
    COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, COMMAND_SYNC_STATE, COMMAND_TAKE_MESSAGES,
    CaptureEvent, ControlError, ControlListener, CrawlReport, ErrorCode, InboxMessage,
    LineHolderInfo, ListInfo, MAX_FRAME_BYTES, MAX_REQUEST_FRAME_BYTES, NetworkRecordView,
    NetworkSettingsInput, Offer, PROTOCOL_VERSION, QueryAnswer, ReliablePeerInfo, Request,
    Response, StatusInfo, Value, read_frame_with_limit, write_frame,
};
use owc_crawl::{CrawlOutcome, CrawlRequest, CrawlStore, Ending, crawl_shared};
use owc_diary::{Diary, Line};
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_membership::{
    AnnouncedOffer, ListSettings, NetworkCapabilities, NetworkLimits, NetworkSettings,
    RecordChange, SignedAccessRequest, SignedNetworkRecord, format_id, has_membership,
    load_membership, parse_id,
};
use owc_net::{
    ConnectError, Multiaddr, NetClient, NetConfig, NetHandle, NetMembershipConfig, format_peer_id,
    parse_peer_id,
};
use owc_parse::ParseProgram;
use owc_query::QueryLimits;
use owc_store::{Readers, RowsBuilder, Store};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::format::{capture_event, crawl_requests, hex};

const OFFER_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const STORAGE_MEASURE_INTERVAL: Duration = Duration::from_secs(60 * 60);

pub const DEFAULT_PROGRESS_CAPACITY: usize = 256;
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct NetOptions {
    pub listen: Vec<Multiaddr>,
    pub seeds: Vec<Multiaddr>,
    pub enable_igd: bool,
}

#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub progress_capacity: usize,
    pub write_timeout: Duration,
    pub net: Option<NetOptions>,
}

impl Default for DaemonOptions {
    fn default() -> DaemonOptions {
        DaemonOptions {
            progress_capacity: DEFAULT_PROGRESS_CAPACITY,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            net: None,
        }
    }
}

#[derive(Clone)]
struct ConnectionContext {
    data: Arc<PathBuf>,
    peer_id: Arc<String>,
    active_crawls: Arc<AtomicU32>,
    net: Option<NetClient>,
    progress_capacity: usize,
    write_timeout: Duration,
    stop_tx: mpsc::UnboundedSender<UnixStream>,
    crawl_req_tx: mpsc::UnboundedSender<CrawlSubmission>,
    readers: Arc<Readers>,
}

struct CrawlSubmission {
    pattern: String,
    request: CrawlRequest,
    progress: mpsc::Sender<CaptureEvent>,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    drop_subscriber: Arc<watch::Sender<bool>>,
}

struct ActiveCounter(Arc<AtomicU32>);

impl ActiveCounter {
    fn enter(counter: Arc<AtomicU32>) -> ActiveCounter {
        counter.fetch_add(1, Ordering::Relaxed);
        ActiveCounter(counter)
    }
}

impl Drop for ActiveCounter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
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
        net,
    } = options;
    let mut store = Store::open(&data).map_err(|error| format!("{}: {error}", data.display()))?;
    let peer_id = Arc::new(hex(&store.peer()));
    let diary = Diary::open(&data);
    let started = tokio::time::Instant::now();
    diary.write(Line::new("peer_started").text("peer", &peer_id));
    let (net_handle, listener) = match start_parts(&data, &store, &diary, net).await {
        Ok(parts) => parts,
        Err(error) => {
            close_diary(diary, &peer_id, started, Some(&error)).await;
            return Err(error);
        }
    };
    let net_client = net_handle.as_ref().map(|handle| handle.client());
    let offer_task = net_client
        .clone()
        .map(|net| tokio::spawn(tell_what_this_peer_offers(Arc::new(data.clone()), net)));
    let readers = Readers::new();
    let rows_builder = RowsBuilder::start(
        data.clone(),
        program.clone(),
        Arc::clone(&readers),
        |error| {
            eprintln!("owc: building rows: {error}");
        },
    );
    store.tell_when_changed(rows_builder.waker());
    let crawl_store = Arc::new(CrawlStore::new(store, program, Arc::clone(&readers)));
    let fetcher = Arc::new(fetcher);
    let data = Arc::new(data);
    let active_crawls = Arc::new(AtomicU32::new(0));

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<UnixStream>();
    let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel::<String>();
    let (crawl_req_tx, mut crawl_req_rx) = mpsc::unbounded_channel::<CrawlSubmission>();

    let mut crawl_tasks = JoinSet::new();
    let mut conn_tasks = JoinSet::new();
    let mut stop_waiters = Vec::new();
    let mut fatal_error = None;

    let conn_ctx = ConnectionContext {
        data: Arc::clone(&data),
        peer_id: Arc::clone(&peer_id),
        active_crawls: Arc::clone(&active_crawls),
        net: net_client,
        progress_capacity,
        write_timeout,
        stop_tx: stop_tx.clone(),
        crawl_req_tx: crawl_req_tx.clone(),
        readers,
    };

    tokio::pin!(shutdown);

    loop {
        tokio::select! {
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
                let diary = diary.clone();
                crawl_tasks.spawn(async move {
                    run_crawl_worker(
                        fetcher,
                        crawl_store,
                        data,
                        active_crawls,
                        cancel,
                        fatal_tx,
                        diary,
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

    crawl_req_rx.close();
    while let Some(submission) = crawl_req_rx.recv().await {
        let _ = submission.done.send(Err(ControlError::new(
            ErrorCode::Cancelled,
            "peer is stopping",
        )));
    }

    let _ = cancel_tx.send(true);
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
    conn_tasks.abort_all();

    if let Some(task) = offer_task {
        task.abort();
    }
    if let Some(handle) = net_handle
        && let Err(error) = handle.shutdown().await
    {
        eprintln!("owc: {error}");
    }

    let _ = tokio::task::spawn_blocking(move || drop(rows_builder)).await;
    let remove_result = listener.remove();
    close_diary(diary, &peer_id, started, fatal_error.as_deref()).await;
    drop(crawl_store);

    while let Ok(stream) = stop_rx.try_recv() {
        stop_waiters.push(stream);
    }
    for mut stream in stop_waiters {
        let _ = timeout(
            write_timeout,
            write_frame(&mut stream, &Response::stopped()),
        )
        .await;
    }

    if let Some(error) = fatal_error {
        return Err(error);
    }
    remove_result.map_err(|error| format!("removing control socket failed: {error}"))
}

fn announced(offer: &Offer) -> AnnouncedOffer {
    AnnouncedOffer {
        storage_bytes: offer.storage_bytes,
        bandwidth_bytes_per_day: offer.bandwidth_bytes_per_day,
        cores: offer.cores,
        memory_bytes: offer.memory_bytes,
        has_browser: false,
        asking_members: offer.asking_members.unwrap_or(0),
    }
}

fn bytes_under(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => bytes_under(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

async fn tell_what_this_peer_offers(data: Arc<PathBuf>, net: NetClient) {
    let mut storage_used = None;
    let mut storage_measured = tokio::time::Instant::now();
    loop {
        let now = tokio::time::Instant::now();
        if storage_used.is_none() || now >= storage_measured + STORAGE_MEASURE_INTERVAL {
            let folder = Arc::clone(&data);
            storage_used = tokio::task::spawn_blocking(move || bytes_under(&folder))
                .await
                .ok();
            storage_measured = now;
        }
        if let Ok(offer) = Offer::load(&data) {
            net.set_offer(announced(&offer), storage_used.unwrap_or(0));
        }
        tokio::time::sleep(OFFER_CHECK_INTERVAL).await;
    }
}

async fn start_parts(
    data: &Path,
    store: &Store,
    diary: &Diary,
    net: Option<NetOptions>,
) -> Result<(Option<NetHandle>, ControlListener), String> {
    let net_handle = match net {
        Some(settings) if has_membership(data) => {
            let loaded = load_membership(data)?;
            let mut merged_seeds = settings.seeds;
            for raw in &loaded.trust.seeds {
                if let Ok(addr) = raw.parse::<Multiaddr>()
                    && !merged_seeds.contains(&addr)
                {
                    merged_seeds.push(addr);
                }
            }
            let pending_request = loaded
                .trust
                .pending_request
                .as_ref()
                .map(|env| SignedAccessRequest::from_envelope(env.clone()))
                .transpose()
                .map_err(|error| error.to_string())?;
            let fetch_full_state = loaded
                .state
                .latest_record()
                .is_some_and(|record| record.is_admin(&loaded.member_key.public()));
            let membership_config = NetMembershipConfig {
                dir: Some(data.to_path_buf()),
                member_key: loaded.member_key,
                pass: loaded.pass,
                pending_request,
                seeds: loaded.trust.seeds,
                state: loaded.state,
                fetch_full_state,
            };
            let mut config = NetConfig::new(store.peer_secret(), membership_config);
            config.offer = announced(&Offer::load(data)?);
            if !settings.listen.is_empty() {
                config.listen = settings.listen;
            }
            config.seeds = merged_seeds;
            config.enable_igd = settings.enable_igd;
            config.diary = diary.clone();
            Some(owc_net::start(config).await?)
        }
        Some(settings) if !settings.listen.is_empty() || !settings.seeds.is_empty() => {
            return Err(
                "cannot use --listen or --seed before creating or joining a network (`owc network create` or `owc peer join`)"
                    .to_owned(),
            );
        }
        _ => None,
    };
    let listener = match ControlListener::bind(data) {
        Ok(listener) => listener,
        Err(error) => {
            if let Some(handle) = net_handle {
                let _ = handle.shutdown().await;
            }
            return Err(format!("{}: {error}", data.display()));
        }
    };
    Ok((net_handle, listener))
}

async fn close_diary(
    diary: Diary,
    peer_id: &str,
    started: tokio::time::Instant,
    problem: Option<&str>,
) {
    let stopped = Line::new("peer_stopped").text("peer", peer_id);
    let stopped = match problem {
        Some(problem) => stopped.text("problem", problem),
        None => stopped,
    };
    diary.write(stopped.took(started.elapsed()));
    let _ = tokio::task::spawn_blocking(move || diary.close()).await;
}

#[allow(clippy::too_many_arguments)]
async fn run_crawl_worker<L, C>(
    fetcher: Arc<Fetcher<L, C>>,
    crawl_store: Arc<CrawlStore>,
    data: Arc<PathBuf>,
    active_crawls: Arc<AtomicU32>,
    cancel: watch::Receiver<bool>,
    fatal_tx: mpsc::UnboundedSender<String>,
    diary: Diary,
    submission: CrawlSubmission,
) where
    L: Lookup + Send + Sync + 'static,
    C: AddressCheck + Send + Sync + 'static,
{
    let _active = ActiveCounter::enter(active_crawls);
    let mut progress = Some(submission.progress);
    let mut done = Some(submission.done);
    let mut drop_subscriber = Some(submission.drop_subscriber);
    let result = crawl_shared(
        &fetcher,
        &crawl_store,
        &data,
        &submission.request,
        cancel,
        &diary,
        |capture| {
            let Some(sender) = progress.as_ref() else {
                return;
            };
            if sender.try_send(capture_event(capture)).is_err() {
                progress = None;
                done = None;
                if let Some(notify) = drop_subscriber.take() {
                    let _ = notify.send(true);
                }
            }
        },
    )
    .await;

    drop(progress);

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
                    "peer is stopping",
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
                let _ = done.send(Err(ControlError::new(ErrorCode::Internal, message)));
            }
        }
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
        data,
        peer_id,
        active_crawls,
        net,
        progress_capacity,
        write_timeout,
        stop_tx,
        crawl_req_tx,
        readers,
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
        let status = net.as_ref().map(NetClient::status);
        let info = StatusInfo {
            peer_id: (*peer_id).clone(),
            protocol_version: PROTOCOL_VERSION,
            active_crawls: active_crawls.load(Ordering::Relaxed),
            pid: Some(std::process::id()),
            reach: status
                .as_ref()
                .map(|status| status.reach.as_str().to_owned()),
            listen_addresses: status
                .as_ref()
                .map(|status| status.listen_addresses.clone()),
            external_addresses: status
                .as_ref()
                .map(|status| status.external_addresses.clone()),
            mapped_port: status.as_ref().and_then(|status| status.mapped_port),
            connected_peers: status.as_ref().map(|status| status.connected_peers),
            port_map_status: status
                .as_ref()
                .and_then(|status| status.port_map.status_tag()),
            open_lines: status.as_ref().map(|status| status.open_lines.clone()),
            held_lines: status.as_ref().map(|status| status.held_lines),
            member_id: status.as_ref().map(|status| status.member_id.clone()),
            network_id: status.as_ref().map(|status| status.network_id.clone()),
            role: status.as_ref().map(|status| status.role.clone()),
            network_record_version: status.as_ref().map(|status| status.network_record_version),
            peer_members: status.as_ref().map(|status| status.peer_members.clone()),
            neighbours: status.as_ref().map(|status| status.neighbours.clone()),
            announcements: status.as_ref().map(|status| status.announcements),
            announcements_fingerprint: status
                .as_ref()
                .map(|status| status.announcements_fingerprint.clone()),
        };
        if !write_bounded(&mut stream, &Response::status(info), write_timeout).await || !check {
            return;
        }
        checked = true;
    };
    match request.command {
        COMMAND_LIST => {
            let response = handle_list(net.as_ref(), request.shelf.unwrap_or_default()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_RESTART_LIST => {
            let response = match net.as_ref() {
                None => Response::error(ErrorCode::Internal, "networking is not enabled"),
                Some(net) => match net.restart_list().await {
                    Ok(()) => Response::ok(),
                    Err(error) => Response::error(ErrorCode::InvalidRequest, error),
                },
            };
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_NETWORK_SHOW => {
            let response = handle_network_show(net.as_ref()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_NETWORK_EDIT => {
            let response = handle_network_edit(net.as_ref(), request.settings).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_REQUESTS => {
            let response = handle_member_requests(net.as_ref()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_APPROVE => {
            let response = handle_member_approve(net.as_ref(), request.member).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_REMOVE => {
            let response = handle_member_remove(net.as_ref(), request.member).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_MAKE_ADMIN => {
            let response =
                handle_member_role_change(net.as_ref(), request.member, RecordChange::AddAdmin)
                    .await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_REMOVE_ADMIN => {
            let response =
                handle_member_role_change(net.as_ref(), request.member, RecordChange::RemoveAdmin)
                    .await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_MAKE_OWNER => {
            let response =
                handle_member_role_change(net.as_ref(), request.member, RecordChange::AddOwner)
                    .await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_MEMBER_STEP_DOWN => {
            let response = handle_member_step_down(net.as_ref()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SYNC_STATE => {
            let response = handle_sync_state(net.as_ref()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_REACH_PEER => {
            let response = handle_reach_peer(net.as_ref(), request.peer).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_FIND_LINES => {
            let response = handle_find_lines(net.as_ref(), request.line_query).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SEND_MESSAGE => {
            let response = handle_send_message(net.as_ref(), request.message).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SEND_DIRECT => {
            let response = handle_send_direct(net.as_ref(), request.message).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_CALLBACK => {
            let response = handle_callback(net.as_ref(), request.line_query).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_SQL => {
            let (mut reader, mut writer) = stream.split();
            let answering = send_answer(&mut writer, &data, request.sql, &readers);
            let _ = unless_hung_up(&mut reader, answering).await;
        }
        COMMAND_PUNCH => {
            let response = handle_punch(net.as_ref(), request.line_query).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_TAKE_MESSAGES => {
            let response = handle_take_messages(net.as_ref()).await;
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        COMMAND_STOP => {
            if let Err(error) = stop_tx.send(stream) {
                let mut stream = error.0;
                let _ = write_bounded(&mut stream, &Response::stopped(), write_timeout).await;
            }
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
            for (pattern, crawl_request) in crawls {
                let submitted = crawl_req_tx.send(CrawlSubmission {
                    pattern,
                    request: crawl_request,
                    progress: progress_tx.clone(),
                    done: done_tx.clone(),
                    drop_subscriber: Arc::clone(&drop_tx),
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
                    event = progress_rx.recv() => event,
                };
                let Some(event) = next else {
                    break;
                };
                let response = Response::capture(event);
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
    data: &std::path::Path,
    sql: Option<String>,
    readers: &Arc<Readers>,
) {
    let last = match send_rows(writer, data, sql, readers).await {
        Ok(()) => Response::answer_done(),
        Err(Some(refusal)) => Response::error(ErrorCode::InvalidRequest, refusal),
        Err(None) => return,
    };
    let _ = write_frame(writer, &last).await;
}

async fn send_rows(
    writer: &mut (impl AsyncWrite + Unpin),
    data: &std::path::Path,
    sql: Option<String>,
    readers: &Arc<Readers>,
) -> Result<(), Option<String>> {
    let sql = sql.ok_or_else(|| "missing sql".to_owned())?;
    let limits = QueryLimits::offering(Offer::load(data)?.memory_bytes)?;
    let mut answer = owc_query::ask(data, &sql, limits, readers).await?;
    let mut framer = Framer::new(answer.columns.clone(), limits)?;
    while let Some(rows) = answer.next_rows().await {
        for row in rows? {
            if let Some(frame) = framer.push(row.into_iter().map(value_of).collect())? {
                write_frame(writer, &frame).await.map_err(|_| None)?;
            }
        }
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

async fn handle_find_lines(
    net: Option<&NetClient>,
    args: Option<owc_control::LineQueryArgs>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(args) = args else {
        return Response::error(ErrorCode::InvalidRequest, "missing line query arguments");
    };
    let via: Multiaddr = match args.via.parse() {
        Ok(addr) => addr,
        Err(error) => {
            return Response::error(
                ErrorCode::InvalidRequest,
                format!("invalid via address: {error}"),
            );
        }
    };
    let target = match parse_peer_id(&args.target) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.find_lines(via, target).await {
        Ok(lookup) => Response::lines(
            lookup.reach.as_str().to_owned(),
            lookup
                .holders
                .into_iter()
                .map(|holder| LineHolderInfo {
                    peer_id: format_peer_id(&holder.peer_id),
                    addrs: holder.addrs,
                })
                .collect(),
        ),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_send_message(
    net: Option<&NetClient>,
    args: Option<owc_control::SendMessageArgs>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(args) = args else {
        return Response::error(ErrorCode::InvalidRequest, "missing message arguments");
    };
    let Some(via_raw) = args.via else {
        return Response::error(ErrorCode::InvalidRequest, "missing via address");
    };
    let via: Multiaddr = match via_raw.parse() {
        Ok(addr) => addr,
        Err(error) => {
            return Response::error(
                ErrorCode::InvalidRequest,
                format!("invalid via address: {error}"),
            );
        }
    };
    let target = match parse_peer_id(&args.target) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.send_small_message(via, target, args.payload).await {
        Ok(()) => Response::ok(),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_send_direct(
    net: Option<&NetClient>,
    args: Option<owc_control::SendMessageArgs>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(args) = args else {
        return Response::error(ErrorCode::InvalidRequest, "missing message arguments");
    };
    let target = match parse_peer_id(&args.target) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.send_direct_message(target, args.payload).await {
        Ok(()) => Response::ok(),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_callback(
    net: Option<&NetClient>,
    args: Option<owc_control::LineQueryArgs>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(args) = args else {
        return Response::error(ErrorCode::InvalidRequest, "missing callback arguments");
    };
    let via: Multiaddr = match args.via.parse() {
        Ok(addr) => addr,
        Err(error) => {
            return Response::error(
                ErrorCode::InvalidRequest,
                format!("invalid via address: {error}"),
            );
        }
    };
    let target = match parse_peer_id(&args.target) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.request_callback(via, target).await {
        Ok(()) => Response::ok(),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_punch(
    net: Option<&NetClient>,
    args: Option<owc_control::LineQueryArgs>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(args) = args else {
        return Response::error_with_kind(
            ErrorCode::InvalidRequest,
            "invalid",
            "missing punch arguments",
        );
    };
    let via: Multiaddr = match args.via.parse() {
        Ok(addr) => addr,
        Err(error) => {
            return Response::error_with_kind(
                ErrorCode::InvalidRequest,
                "invalid",
                format!("invalid via address: {error}"),
            );
        }
    };
    let target = match parse_peer_id(&args.target) {
        Ok(id) => id,
        Err(error) => {
            return Response::error_with_kind(
                ErrorCode::InvalidRequest,
                "invalid",
                error.to_string(),
            );
        }
    };
    match net.request_punch(via, target).await {
        Ok(()) => Response::ok(),
        Err(error) => {
            let code = match error {
                ConnectError::Invalid(_) => ErrorCode::InvalidRequest,
                ConnectError::Overloaded(_) => ErrorCode::Busy,
                ConnectError::NotHeld(_)
                | ConnectError::HolderUnavailable(_)
                | ConnectError::CannotPunch(_)
                | ConnectError::DirectFailed(_)
                | ConnectError::Unauthorized(_) => ErrorCode::Internal,
            };
            Response::error_with_kind(code, error.kind(), error.message())
        }
    }
}

async fn handle_reach_peer(net: Option<&NetClient>, peer: Option<String>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let target = match peer.as_deref().map(parse_peer_id) {
        Some(Ok(id)) => id,
        Some(Err(error)) => {
            return Response::error_with_kind(
                ErrorCode::InvalidRequest,
                "invalid",
                error.to_string(),
            );
        }
        None => {
            return Response::error_with_kind(ErrorCode::InvalidRequest, "invalid", "missing peer");
        }
    };
    match net.reach_peer(target).await {
        Ok(()) => Response::ok(),
        Err(error) => Response::error_with_kind(ErrorCode::Internal, error.kind(), error.message()),
    }
}

async fn handle_take_messages(net: Option<&NetClient>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    match net.take_messages().await {
        Ok(messages) => Response::messages(
            messages
                .into_iter()
                .map(|message| InboxMessage {
                    from: format_peer_id(&message.from),
                    payload: message.payload,
                })
                .collect(),
        ),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn record_view(record: &SignedNetworkRecord) -> NetworkRecordView {
    let payload = record.payload();
    NetworkRecordView {
        network_id: format_id(&record.network_id()),
        version: record.version(),
        name: payload.settings.name.clone(),
        rules: payload.settings.rules.clone(),
        honour_robots_txt: payload.settings.capabilities.honour_robots_txt,
        browser_rendering: payload.settings.capabilities.browser_rendering,
        per_peer_requests_per_sec: payload.settings.limits.per_peer_requests_per_sec,
        per_network_requests_per_sec: payload.settings.limits.per_network_requests_per_sec,
        max_crawl_pages: payload.settings.limits.max_crawl_pages,
        max_document_bytes: payload.settings.limits.max_document_bytes,
        max_parse_memory_bytes: payload.settings.limits.max_parse_memory_bytes,
        max_parse_time_secs: payload.settings.limits.max_parse_time_secs,
        copies: payload.settings.copies,
        admins: payload.admins.iter().map(|id| format_id(id)).collect(),
        former_admins: payload
            .former_admins
            .iter()
            .map(|id| format_id(id))
            .collect(),
        owners: payload.owners.iter().map(|id| format_id(id)).collect(),
        signed_by: format_id(&payload.signed_by),
        shift_secs: payload.settings.list.shift_secs,
        watchers: payload.settings.list.watchers,
        reliable_one_in: payload.settings.list.reliable_one_in,
        long_period_secs: payload.settings.list.long_period_secs,
        short_period_secs: payload.settings.list.short_period_secs,
        bandwidth_cap: payload.settings.list.bandwidth_cap,
    }
}

async fn handle_list(net: Option<&NetClient>, shelf: String) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    match net.reliable_list(shelf).await {
        Ok(Some(view)) => Response::list(ListInfo {
            shift: view.mark.shift,
            restart: view.mark.restart,
            fingerprint: format_id(&view.mark.fingerprint),
            fixed: view.fixed,
            notes: view.notes as u64,
            watchers: view.watchers.iter().map(format_id).collect(),
            ranked: view.ranked as u64,
            reliable: view
                .reliable
                .iter()
                .map(|ranked| ReliablePeerInfo {
                    peer: format_id(&ranked.peer),
                    member: format_id(&ranked.member),
                    score: ranked.score(),
                    open: ranked.open,
                    bandwidth: ranked.bandwidth,
                })
                .collect(),
            shelf: view.shelf,
            librarians: view.librarians.iter().map(format_id).collect(),
        }),
        Ok(None) => Response::error(
            ErrorCode::Internal,
            "this peer holds no list of reliable peers yet",
        ),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_network_show(net: Option<&NetClient>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let record = match net.network_record().await {
        Ok(record) => record,
        Err(_) => {
            let _ = net.sync_state().await;
            match net.network_record().await {
                Ok(record) => record,
                Err(error) => return Response::error(ErrorCode::Internal, error),
            }
        }
    };
    Response::network_record(record_view(&record))
}

async fn handle_network_edit(
    net: Option<&NetClient>,
    input: Option<NetworkSettingsInput>,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(input) = input else {
        return Response::error(ErrorCode::InvalidRequest, "missing network settings");
    };
    let settings = NetworkSettings {
        name: input.name,
        rules: input.rules,
        capabilities: NetworkCapabilities {
            honour_robots_txt: input.honour_robots_txt,
            browser_rendering: input.browser_rendering,
        },
        limits: NetworkLimits {
            per_peer_requests_per_sec: input.per_peer_requests_per_sec,
            per_network_requests_per_sec: input.per_network_requests_per_sec,
            max_crawl_pages: input.max_crawl_pages,
            max_document_bytes: input.max_document_bytes,
            max_parse_memory_bytes: input.max_parse_memory_bytes,
            max_parse_time_secs: input.max_parse_time_secs,
        },
        copies: input.copies,
        list: ListSettings {
            shift_secs: input.shift_secs,
            watchers: input.watchers,
            reliable_one_in: input.reliable_one_in,
            long_period_secs: input.long_period_secs,
            short_period_secs: input.short_period_secs,
            bandwidth_cap: input.bandwidth_cap,
        },
    };
    match net.update_settings(settings).await {
        Ok(record) => Response::network_record(record_view(&record)),
        Err(error) => Response::error(ErrorCode::InvalidRequest, error),
    }
}

async fn handle_member_requests(net: Option<&NetClient>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    match net.access_requests().await {
        Ok(requests) => Response::access_requests(
            requests
                .into_iter()
                .map(|req| AccessRequestInfo {
                    member_id: format_id(&req.member_id()),
                    requested_at: req.requested_at(),
                    note: req.note().map(ToOwned::to_owned),
                })
                .collect(),
        ),
        Err(error) => Response::error(ErrorCode::Internal, error),
    }
}

async fn handle_member_approve(net: Option<&NetClient>, member: Option<String>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(member_raw) = member else {
        return Response::error(ErrorCode::InvalidRequest, "missing member id");
    };
    let member_id = match parse_id(&member_raw) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.approve_member(member_id, now_millis()).await {
        Ok(_) => Response::ok(),
        Err(error) => Response::error(ErrorCode::InvalidRequest, error),
    }
}

async fn handle_member_remove(net: Option<&NetClient>, member: Option<String>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(member_raw) = member else {
        return Response::error(ErrorCode::InvalidRequest, "missing member id");
    };
    let member_id = match parse_id(&member_raw) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.remove_member(member_id, now_millis()).await {
        Ok(_) => Response::ok(),
        Err(error) => Response::error(ErrorCode::InvalidRequest, error),
    }
}

async fn handle_member_role_change(
    net: Option<&NetClient>,
    member: Option<String>,
    build: fn([u8; 32]) -> RecordChange,
) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    let Some(member_raw) = member else {
        return Response::error(ErrorCode::InvalidRequest, "missing member id");
    };
    let member_id = match parse_id(&member_raw) {
        Ok(id) => id,
        Err(error) => return Response::error(ErrorCode::InvalidRequest, error.to_string()),
    };
    match net.apply_record_change(build(member_id)).await {
        Ok(record) => Response::network_record(record_view(&record)),
        Err(error) => Response::error(ErrorCode::InvalidRequest, error),
    }
}

async fn handle_member_step_down(net: Option<&NetClient>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    match net.apply_record_change(RecordChange::StepDownOwner).await {
        Ok(record) => Response::network_record(record_view(&record)),
        Err(error) => Response::error(ErrorCode::InvalidRequest, error),
    }
}

async fn handle_sync_state(net: Option<&NetClient>) -> Response {
    let Some(net) = net else {
        return Response::error(ErrorCode::Internal, "networking is not enabled");
    };
    match net.sync_state().await {
        Ok(()) => Response::ok(),
        Err(error) => Response::error(ErrorCode::Internal, error),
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

    #[tokio::test]
    async fn slow_subscriber_channel_overflow_drops_subscriber_and_finishes_crawl() {
        let dir = tempfile::Builder::new()
            .prefix("owc")
            .tempdir_in("/tmp")
            .unwrap();
        let store = Store::open(dir.path()).unwrap();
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
        let active_crawls = Arc::new(AtomicU32::new(0));
        let (_cancel_tx, cancel_rx) = watch::channel(false);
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
            Diary::default(),
            CrawlSubmission {
                pattern: "http://example.test/a/*".to_owned(),
                request,
                progress: progress_tx,
                done: done_tx,
                drop_subscriber: Arc::new(drop_tx),
            },
        )
        .await;

        assert_eq!(active_crawls.load(Ordering::Relaxed), 0);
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
