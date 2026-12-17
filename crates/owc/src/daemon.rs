use std::fs::{File, OpenOptions};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use owc_control::{
    COMMAND_CRAWL, COMMAND_DOCTOR, COMMAND_INVITE, COMMAND_LOGS, COMMAND_SQL, COMMAND_STATUS,
    COMMAND_STOP, CaptureEvent, ControlError, ControlListener, CrawlReport, ErrorCode, LogEntry,
    MAX_FRAME_BYTES, MAX_LOG_ENTRIES, MAX_REQUEST_FRAME_BYTES, PROTOCOL_VERSION, QueryAnswer,
    QueryStatus, RecentLogs, Request, Response, Value, read_frame_with_limit, write_frame,
};
use owc_crawl::CrawlRequest;
use owc_fetcher::{AddressCheck, Fetcher, Lookup};
use owc_logs::{Line, Logs};
use owc_parse::ParseProgram;
use owc_query::QueryLimits;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::format::crawl_requests;
use crate::mesh::{Mesh, MeshConfig};
use crate::network::Membership;

pub const DEFAULT_PROGRESS_CAPACITY: usize = 256;
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub progress_capacity: usize,
    pub write_timeout: Duration,
    pub mesh: MeshConfig,
}

impl Default for DaemonOptions {
    fn default() -> DaemonOptions {
        DaemonOptions {
            progress_capacity: DEFAULT_PROGRESS_CAPACITY,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            mesh: MeshConfig::default(),
        }
    }
}

#[derive(Clone)]
struct ConnectionContext {
    mesh: Arc<Mesh>,
    progress_capacity: usize,
    write_timeout: Duration,
    stop_tx: mpsc::UnboundedSender<UnixStream>,
    crawl_req_tx: mpsc::UnboundedSender<CrawlSubmission>,
    doctor: Arc<tokio::sync::Mutex<()>>,
    folder: Arc<PathBuf>,
}

struct CrawlSubmission {
    pattern: String,
    request: CrawlRequest,
    progress: mpsc::Sender<CaptureEvent>,
    done: mpsc::UnboundedSender<Result<CrawlReport, ControlError>>,
    signal: watch::Sender<owc_crawl::Signal>,
}

fn acquire_lock(dir: &std::path::Path) -> Result<File, String> {
    let path = dir.join("lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.try_lock()
        .map_err(|_| format!("another peer is already using {}", dir.display()))?;
    Ok(file)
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
        mesh: mut mesh_config,
    } = options;
    let (saved, key) = Membership::load(&data)?;
    mesh_config.replication_k = usize::from(saved.network.protection.copies.get());
    mesh_config.pack_max_age_secs = u64::from(saved.network.protection.max_age_seconds.get());
    mesh_config.pack_seal_interval =
        Duration::from_secs(mesh_config.pack_max_age_secs.clamp(1, 60));
    mesh_config.peer_ttl_secs = u64::from(saved.network.protection.offline_grace_seconds).max(60);
    mesh_config.peer_record_refresh_secs = mesh_config
        .peer_record_refresh_secs
        .min((mesh_config.peer_ttl_secs / 3).max(1));
    let lock = acquire_lock(&data)?;
    let peer_id = saved.peer.to_string();
    let logs = Logs::open(&data);
    let started = tokio::time::Instant::now();
    logs.write(Line::new("peer_started").text("peer", &peer_id));

    let mesh = match Mesh::start(
        data.clone(),
        saved.network,
        key,
        Arc::new(fetcher),
        program,
        logs.clone(),
        mesh_config,
    )
    .await
    {
        Ok(mesh) => mesh,
        Err(error) => {
            close_logs(logs, &peer_id, started, Some(&error)).await;
            return Err(error);
        }
    };
    let listener = match ControlListener::bind(&data) {
        Ok(listener) => listener,
        Err(error) => {
            let error = format!("{}: {error}", data.display());
            mesh.shutdown().await;
            close_logs(logs, &peer_id, started, Some(&error)).await;
            return Err(error);
        }
    };

    let data = Arc::new(data);
    let (cancel_tx, cancel_rx) = watch::channel(owc_crawl::Signal::Running);
    let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<UnixStream>();
    let (crawl_req_tx, mut crawl_req_rx) = mpsc::unbounded_channel::<CrawlSubmission>();

    let mut crawl_tasks = JoinSet::new();
    let mut conn_tasks = JoinSet::new();
    let mut stop_waiters = Vec::new();
    let mut fatal_error = None;

    let conn_ctx = ConnectionContext {
        mesh: Arc::clone(&mesh),
        progress_capacity,
        write_timeout,
        stop_tx: stop_tx.clone(),
        crawl_req_tx: crawl_req_tx.clone(),
        doctor: Arc::default(),
        folder: Arc::clone(&data),
    };

    let mesh_loop = Arc::clone(&mesh).run();
    tokio::pin!(mesh_loop, shutdown);

    loop {
        tokio::select! {
            result = &mut mesh_loop => {
                if let Err(error) = result {
                    fatal_error = Some(format!("mesh stopped: {error}"));
                }
                break;
            }
            _ = &mut shutdown => {
                break;
            }
            Some(stream) = stop_rx.recv() => {
                stop_waiters.push(stream);
                break;
            }
            Some(submission) = crawl_req_rx.recv() => {
                let mesh = Arc::clone(&mesh);
                let mut global_cancel = cancel_rx.clone();
                crawl_tasks.spawn(async move {
                    let signal = submission.signal;
                    let crawl = mesh.start_crawl(
                        submission.pattern,
                        submission.request,
                        Some(submission.progress),
                        signal.subscribe(),
                    );
                    tokio::pin!(crawl);
                    let result = tokio::select! {
                        res = &mut crawl => res,
                        _ = global_cancel.changed() => {
                            signal.send_if_modified(|s| {
                                if *s != owc_crawl::Signal::Running { return false; }
                                *s = owc_crawl::Signal::Shutdown;
                                true
                            });
                            crawl.await
                        }
                    };
                    match result {
                        Ok(report) => {
                            let _ = submission.done.send(Ok(report));
                        }
                        Err(msg) => {
                            let code = if *signal.borrow() != owc_crawl::Signal::Running {
                                ErrorCode::Cancelled
                            } else {
                                ErrorCode::Internal
                            };
                            let _ = submission.done.send(Err(ControlError::new(code, msg)));
                        }
                    }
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

    drop(conn_ctx);
    crawl_req_rx.close();
    while let Some(submission) = crawl_req_rx.recv().await {
        let _ = submission.done.send(Err(ControlError::new(
            ErrorCode::Cancelled,
            "peer is stopping",
        )));
    }

    let _ = cancel_tx.send(owc_crawl::Signal::Shutdown);
    while crawl_tasks.join_next().await.is_some() {}
    mesh.shutdown().await;

    let _ = timeout(Duration::from_secs(1), async {
        while conn_tasks.join_next().await.is_some() {}
    })
    .await;
    conn_tasks.shutdown().await;

    let remove_result = listener.remove();
    close_logs(logs, &peer_id, started, fatal_error.as_deref()).await;
    drop(mesh);
    drop(lock);

    while let Ok(stream) = stop_rx.try_recv() {
        stop_waiters.push(stream);
    }
    let response = Response::stopped();
    for mut stream in stop_waiters {
        let _ = timeout(write_timeout, write_frame(&mut stream, &response)).await;
    }

    if let Some(error) = fatal_error {
        return Err(error);
    }
    remove_result.map_err(|error| format!("removing control socket failed: {error}"))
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

async fn handle_connection(mut stream: UnixStream, ctx: ConnectionContext) {
    let ConnectionContext {
        mesh,
        progress_capacity,
        write_timeout,
        stop_tx,
        crawl_req_tx,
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
        let info = mesh.status();
        if !write_bounded(&mut stream, &Response::status(info), write_timeout).await || !check {
            return;
        }
        checked = true;
    };
    match request.command {
        owc_control::protocol::COMMAND_REPORTS => {
            let response = Response::reports(mesh.network_view());
            let _ = write_bounded(&mut stream, &response, write_timeout).await;
        }
        owc_control::protocol::COMMAND_FLEET => {
            let reply = match (request.peer_id.and_then(|s| s.parse().ok()), request.fleet) {
                (Some(id), Some(operation)) => mesh.manage_local(id, operation).await,
                _ => owc_control::fleet::Reply::Rejected,
            };
            let _ = write_bounded(&mut stream, &Response::fleet(reply), write_timeout).await;
        }
        COMMAND_DOCTOR => {
            let (mut reader, mut writer) = stream.split();
            let examining = async {
                let response = match doctor.try_lock_owned() {
                    Err(_) => Response::error(
                        ErrorCode::InvalidRequest,
                        "another check is still running; try again when it finishes",
                    ),
                    Ok(one) => match crate::doctor::examine(Arc::clone(&mesh), one).await {
                        Ok(report) => Response::doctor(report),
                        Err(error) => Response::error(ErrorCode::Internal, error),
                    },
                };
                write_bounded(&mut writer, &response, write_timeout).await
            };
            let _ = unless_hung_up(&mut reader, examining).await;
        }
        COMMAND_LOGS => {
            let peer_id = mesh.peer_id().to_string();
            let response = match request.logs {
                Some(limit @ 1..=MAX_LOG_ENTRIES) => {
                    match tokio::task::spawn_blocking(move || {
                        owc_logs::recent(&folder, usize::from(limit))
                    })
                    .await
                    {
                        Ok(Ok(entries)) => Response::logs(RecentLogs {
                            peer_id,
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
                Some(id) => match mesh.remove_peer(id).await {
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
                &Response::invitation(mesh.invite()),
                write_timeout,
            )
            .await;
        }
        COMMAND_SQL => {
            let (mut reader, mut writer) = stream.split();
            let answering = send_answer(&mut writer, &mesh, request.sql);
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
            let (signal, _) = watch::channel(owc_crawl::Signal::Running);
            for (pattern, crawl_request) in crawls {
                let submitted = crawl_req_tx.send(CrawlSubmission {
                    pattern,
                    request: crawl_request,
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
                        }
                        continue;
                    }
                    event = progress_rx.recv() => event,
                };
                let Some(event) = next else {
                    break;
                };
                if !write_bounded(&mut stream, &Response::capture(event), write_timeout).await {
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
    mesh: &Arc<Mesh>,
    sql: Option<String>,
) {
    let last = match send_rows(writer, mesh, sql).await {
        Ok(status) => Response::answer_done(status),
        Err(Some(refusal)) => Response::error(ErrorCode::InvalidRequest, refusal),
        Err(None) => return,
    };
    let _ = write_frame(writer, &last).await;
}

async fn send_rows(
    writer: &mut (impl AsyncWrite + Unpin),
    mesh: &Arc<Mesh>,
    sql: Option<String>,
) -> Result<QueryStatus, Option<String>> {
    let sql = sql.ok_or_else(|| "missing sql".to_owned())?;
    let limits = QueryLimits::of_this_machine()?;
    let deadline = tokio::time::Instant::now() + limits.time;
    let mut pack_answer = mesh.run_sql(&sql, limits).await?;
    let status = QueryStatus::Packs {
        footer: pack_answer.coverage.format_footer(),
        incomplete: !pack_answer.coverage.offline_sites.is_empty(),
    };
    let result = tokio::time::timeout_at(deadline, async {
        let mut framer = Framer::new(pack_answer.answer.columns.clone(), limits)?;
        while let Some(rows) = pack_answer.answer.next_rows().await.transpose()? {
            for row in rows {
                if let Some(frame) = framer.push(row.into_iter().map(value_of).collect())? {
                    write_frame(writer, &frame).await.map_err(|_| None)?;
                }
            }
        }
        if let Some(frame) = framer.finish() {
            write_frame(writer, &frame).await.map_err(|_| None)?;
        }
        Ok(())
    })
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
    result.map(|()| status)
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
}
