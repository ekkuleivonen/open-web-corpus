#[allow(dead_code)]
mod check_page;
#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::fs;
use std::path::Path;
use std::time::Duration;

use owc::daemon::{DEFAULT_WRITE_TIMEOUT, DaemonOptions, serve_with_options};
use owc::network::Network;
use owc_control::{
    Client, ClientError, CrawlArgs, ErrorCode, PROTOCOL_VERSION, Request, Response, Value,
    prepare_run_dir, read_frame, socket_path, write_frame,
};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_store::{Segment, Store, snapshot};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

async fn serve<L, C, F>(
    data: std::path::PathBuf,
    fetcher: Fetcher<L, C>,
    shutdown: F,
) -> Result<(), String>
where
    L: owc_fetcher::Lookup + Send + Sync + 'static,
    C: owc_fetcher::AddressCheck + Send + Sync + 'static,
    F: std::future::Future<Output = ()>,
{
    serve_with_options(data, fetcher, checked(), shutdown).await
}

fn checked() -> DaemonOptions {
    DaemonOptions {
        browsers: Some(check_page::browsers()),
        ..DaemonOptions::default()
    }
}

fn short_tempdir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        tempfile::Builder::new()
            .prefix("owc")
            .tempdir_in("/tmp")
            .unwrap()
    }
    #[cfg(not(unix))]
    {
        tempfile::Builder::new().prefix("owc").tempdir().unwrap()
    }
}

fn short_dir() -> tempfile::TempDir {
    let dir = short_tempdir();
    Network::new(None).unwrap().initialise(dir.path()).unwrap();
    dir
}

fn pattern_for(server: &TestServer, text: &str) -> String {
    let (host, path) = text.split_once('/').unwrap_or((text, ""));
    format!("http://{host}:{}/{path}", server.main)
}

fn paced_fetcher(server: &TestServer, interval: Duration) -> Fetcher<TestLookup, OnlyThis> {
    Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        Pace {
            interval,
            longest_wait: Duration::from_secs(2),
        },
    )
}

async fn wait_idle(data: &Path) {
    wait::until("the crawl to finish", || async {
        let status = Client::connect(data).await.unwrap().status().await.unwrap();
        (status.active_crawls == 0).then_some(())
    })
    .await
}

#[tokio::test]
async fn one_request_crawls_every_pattern_at_once_and_status_stays_responsive() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(40));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let first_pattern = pattern_for(&server, "*.small.co.uk/*");
    let second_pattern = pattern_for(&server, "big.test/*");
    let crawl_data = dir.path().to_path_buf();
    let crawls = vec![
        CrawlArgs {
            pattern: first_pattern.clone(),
            from: None,
            limit: Some(5),
        },
        CrawlArgs {
            pattern: second_pattern.clone(),
            from: None,
            limit: Some(5),
        },
    ];
    let crawling = tokio::spawn(async move {
        let mut events = Vec::new();
        let mut reports = Vec::new();
        Client::connect(&crawl_data)
            .await
            .unwrap()
            .crawls(
                crawls,
                |event| events.push(event),
                |report| reports.push(report),
            )
            .await
            .unwrap();
        (reports, events)
    });

    let saw_two_active = wait::until("both crawls to be active or over", || async {
        let status = Client::connect(dir.path())
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        let both_active = status.active_crawls == 2;
        (both_active || crawling.is_finished()).then_some(both_active)
    })
    .await;
    assert!(
        saw_two_active,
        "status never saw both crawls active at once"
    );

    let (mut reports, events) = crawling.await.unwrap();
    reports.sort_by(|a, b| a.pattern.cmp(&b.pattern));
    let mut patterns = vec![first_pattern, second_pattern];
    patterns.sort();
    assert_eq!(
        reports
            .iter()
            .map(|report| report.pattern.clone())
            .collect::<Vec<_>>(),
        patterns
    );
    assert!(reports.iter().all(|report| report.captured == 5));
    assert_eq!(events.len(), 10);

    let idle = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(idle.active_crawls, 0);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store
            .captures(&Segment::from_key("small.co.uk"))
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        store
            .captures(&Segment::from_key("big.test"))
            .unwrap()
            .len(),
        5
    );
}

#[tokio::test]
async fn client_disconnect_leaves_crawl_running_to_completion() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(20));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut raw = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(
        &mut raw,
        &Request::crawl(CrawlArgs {
            pattern: pattern_for(&server, "big.test/*"),
            from: None,
            limit: Some(4),
        }),
    )
    .await
    .unwrap();
    let first: Response = read_frame(&mut raw).await.unwrap().unwrap();
    assert!(
        first
            .crawl
            .unwrap()
            .contains("1 of 1 dispatchers; only on this computer, not durable yet")
    );
    drop(raw);

    wait_idle(dir.path()).await;

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store
            .captures(&Segment::from_key("big.test"))
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn interrupting_the_crawl_request_stops_watching_without_stopping_the_peer() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let peer = tokio::spawn(serve(
        dir.path().to_owned(),
        paced_fetcher(&server, Duration::from_secs(1)),
        std::future::pending(),
    ));
    wait::peer_answers(dir.path(), &peer).await;
    let (signal, interrupted) = oneshot::channel();
    let mut signal = Some(signal);
    let result = Client::connect(dir.path())
        .await
        .unwrap()
        .crawls_until(
            vec![CrawlArgs {
                pattern: pattern_for(&server, "big.test/*"),
                from: None,
                limit: Some(10),
            }],
            |_| {
                if let Some(signal) = signal.take() {
                    signal.send(()).unwrap();
                }
            },
            |_| panic!("reported normal completion"),
            async {
                interrupted.await.unwrap();
                Ok(())
            },
        )
        .await;
    assert!(
        matches!(result, Err(ClientError::Remote(e)) if e.error_code() == ErrorCode::Cancelled && e.message == "stopped watching; saved crawls continue")
    );
    stop(dir.path(), peer).await;
}

#[tokio::test]
async fn stop_cancels_active_crawl_without_faking_done() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(60));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let before = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert!(before.neighbours.is_empty());
    let pattern = pattern_for(&server, "big.test/*");
    let (captured_tx, mut captured_rx) = tokio::sync::mpsc::unbounded_channel();
    let crawl_data = dir.path().to_path_buf();
    let crawl_pattern = pattern.clone();
    let crawl_task = tokio::spawn(async move {
        Client::connect(&crawl_data)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern: crawl_pattern,
                    from: None,
                    limit: Some(10),
                },
                move |event| {
                    let _ = captured_tx.send(event);
                },
            )
            .await
    });

    captured_rx.recv().await.unwrap();
    captured_rx.recv().await.unwrap();

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    assert!(!socket_path(dir.path()).exists());

    let crawl_result = crawl_task.await.unwrap();
    assert!(matches!(
        crawl_result,
        Err(ClientError::Remote(error)) if error.error_code() == ErrorCode::Cancelled
    ));
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn protocol_errors_fail_cleanly_without_stopping_daemon() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut wrong_version = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(
        &mut wrong_version,
        &Request {
            version: PROTOCOL_VERSION + 1,
            command: 1,
            crawl: None,
            crawls: None,
            sql: None,
            logs: None,
            peer_id: None,
            fleet: None,
            query: None,
            query_limit: None,
            allow_no_sandbox: None,
            save_view: None,
            delete_view: None,
            log_level: None,
            network_name: None,
        },
    )
    .await
    .unwrap();
    let response: Response = read_frame(&mut wrong_version).await.unwrap().unwrap();
    assert_eq!(
        response.error.unwrap().error_code(),
        ErrorCode::IncompatibleVersion
    );

    let mut unknown_command = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(
        &mut unknown_command,
        &Request {
            version: PROTOCOL_VERSION,
            command: 99,
            crawl: None,
            crawls: None,
            sql: None,
            logs: None,
            peer_id: None,
            fleet: None,
            query: None,
            query_limit: None,
            allow_no_sandbox: None,
            save_view: None,
            delete_view: None,
            log_level: None,
            network_name: None,
        },
    )
    .await
    .unwrap();
    let response: Response = read_frame(&mut unknown_command).await.unwrap().unwrap();
    assert_eq!(
        response.error.unwrap().error_code(),
        ErrorCode::UnknownCommand
    );

    use owc_control::fleet::{Operation, Reply};
    let peer = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    for command in [14, 15, 16, 12] {
        let mut request = Request::fleet(peer.clone(), Operation::Leave);
        request.command = command;
        if command != 12 {
            request.fleet = None;
        }
        let mut socket = UnixStream::connect(socket_path(dir.path())).await.unwrap();
        write_frame(&mut socket, &request).await.unwrap();
        let response: Response = read_frame(&mut socket).await.unwrap().unwrap();
        let error = response.error.unwrap();
        assert_eq!(error.error_code(), ErrorCode::IncompatibleVersion);
        assert!(error.to_string().contains("restart the peer"));
    }
    let mut missing = Request::fleet(peer, Operation::Inspect);
    missing.fleet = None;
    for request in [
        Request::fleet("not-an-id".into(), Operation::Inspect),
        missing,
    ] {
        let mut socket = UnixStream::connect(socket_path(dir.path())).await.unwrap();
        write_frame(&mut socket, &request).await.unwrap();
        let response: Response = read_frame(&mut socket).await.unwrap().unwrap();
        assert_eq!(response, Response::fleet(Reply::Rejected));
    }

    let invalid = Client::connect(dir.path())
        .await
        .unwrap()
        .crawls(
            vec![
                CrawlArgs {
                    pattern: pattern_for(&server, "big.test/*"),
                    from: None,
                    limit: Some(1),
                },
                CrawlArgs {
                    pattern: "ftp://example.com/*".to_owned(),
                    from: None,
                    limit: Some(1),
                },
            ],
            |_| {},
            |_| {},
        )
        .await;
    assert!(matches!(
        invalid,
        Err(ClientError::Remote(error)) if error.error_code() == ErrorCode::InvalidRequest
    ));

    let status = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(status.active_crawls, 0);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn storage_failure_reports_error_and_exits_daemon_nonzero() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    fs::write(dir.path().join("parts"), b"blocks directory creation").unwrap();

    let result = Client::connect(dir.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: pattern_for(&server, "big.test/*"),
                from: None,
                limit: Some(1),
            },
            |_| {},
        )
        .await;
    assert!(matches!(
        result,
        Err(ClientError::Remote(error)) if error.error_code() == ErrorCode::StorageFailed
    ));

    let exit = daemon.await.unwrap();
    assert!(exit.is_err());
    assert!(!socket_path(dir.path()).exists());
}

#[tokio::test]
async fn stalled_socket_subscriber_receives_the_end() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve_with_options(
            data,
            fetcher,
            DaemonOptions {
                progress_capacity: 1,
                write_timeout: DEFAULT_WRITE_TIMEOUT,
                ..checked()
            },
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut stalled = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(
        &mut stalled,
        &Request::crawl(CrawlArgs {
            pattern: pattern_for(&server, "big.test/*"),
            from: None,
            limit: Some(200),
        }),
    )
    .await
    .unwrap();

    let saved: Response = read_frame(&mut stalled).await.unwrap().unwrap();
    assert!(saved.crawl.is_some());

    wait_idle(dir.path()).await;

    let mut shown = 0;
    let end = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = read_frame::<_, Response>(&mut stalled)
                .await
                .unwrap()
                .unwrap();
            shown += u64::from(response.capture.is_some());
            if let Some(end) = response.crawl_done {
                break end;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(end.captured, 200);
    assert_eq!(end.not_shown, 200 - shown);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store
            .captures(&Segment::from_key("big.test"))
            .unwrap()
            .len(),
        200
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_pauses_mid_answer_still_gets_all_of_it() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve_with_options(
            data,
            fetcher,
            DaemonOptions {
                write_timeout: Duration::from_millis(50),
                ..checked()
            },
            async {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut rows = 0;
    Client::connect(dir.path())
        .await
        .unwrap()
        .sql(
            "WITH t(n) AS (VALUES (1), (2), (3), (4), (5), (6), (7), (8), (9), (10)) SELECT repeat('x', 2000) AS x FROM t a, t b, t c".to_owned(),
            |segment| {
                if rows == 0 {
                    std::thread::sleep(Duration::from_millis(500));
                }
                rows += segment.rows.len();
            },
        )
        .await
        .unwrap();
    assert_eq!(rows, 1000);

    shutdown_tx.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}

async fn links_counted(data: &Path) -> (i64, Option<bool>) {
    let mut rows = Vec::new();
    let status = Client::connect(data)
        .await
        .unwrap()
        .sql("SELECT count(*) FROM links".to_owned(), |answer| {
            rows.extend(answer.rows)
        })
        .await
        .unwrap();
    let owc_control::QueryStatus::Holders { captures, .. } = status else {
        panic!("unexpected local coverage")
    };
    match rows[0][0] {
        Value::Integer(count) => (count, Some(captures.ready < captures.archived)),
        ref other => panic!("{other:?}"),
    }
}

fn rows_built(data: &Path) -> bool {
    snapshot(data)
        .unwrap()
        .iter()
        .flat_map(|files| &files.archives)
        .all(|of| of.ready())
}

async fn stop(data: &Path, peer: JoinHandle<Result<(), String>>) {
    wait::finished("the peer to stop", async {
        Client::connect(data).await.unwrap().stop().await.unwrap();
        peer.await.unwrap().unwrap();
    })
    .await
}

#[tokio::test]
async fn a_peer_answers_while_it_builds_rows_and_links_answer_once_they_are_built() {
    let dir = short_dir();
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("example.com");
    let mut record = owc_store::CaptureRecord::new("https://example.com/", 1, "r1");
    record.format = Some("html".to_owned());
    record.http_status = Some(200);
    let body = Some(b"<a href=/next>next</a>".as_slice());
    store.record_response(&segment, record, body, body).unwrap();
    store.finish_index(&segment).unwrap();
    drop(store);

    let data = dir.path().to_path_buf();
    let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let options = DaemonOptions {
        pause_indexing: Some(paused),
        ..checked()
    };
    let daemon = tokio::spawn(async move {
        serve_with_options(data, Fetcher::new(), options, std::future::pending()).await
    });
    let head = dir
        .path()
        .join("parts")
        .join(segment.dir())
        .join(format!("parsed-v{}", owc_parse::PARSER_VERSION));
    wait::until("the builder to start", || async {
        head.is_file().then_some(())
    })
    .await;
    wait::until("the peer to answer while it builds rows", || async {
        assert!(!daemon.is_finished(), "the peer stopped before it answered");
        Client::connect(dir.path()).await.ok()?.status().await.ok()
    })
    .await;
    assert_eq!(
        wait::finished(
            "links to answer while rows are built",
            links_counted(dir.path())
        )
        .await,
        (0, Some(true))
    );
    assert!(
        !rows_built(dir.path()),
        "the peer did not answer while it built rows: the rows were already built"
    );
    stop(dir.path(), daemon).await;

    let data = dir.path().to_path_buf();
    let daemon =
        tokio::spawn(async move { serve(data, Fetcher::new(), std::future::pending()).await });
    wait::peer_answers(dir.path(), &daemon).await;
    wait::until("the links to be counted", || async {
        (links_counted(dir.path()).await == (1, Some(false))).then_some(())
    })
    .await;
    stop(dir.path(), daemon).await;
}

#[tokio::test]
async fn a_peer_writes_its_logs_and_no_query_reaches_it() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(dir.path()).unwrap());
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move { serve(data, fetcher, std::future::pending()).await });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut reports = Vec::new();
    Client::connect(dir.path())
        .await
        .unwrap()
        .crawls(
            vec![CrawlArgs {
                pattern: pattern_for(&server, "big.test/*"),
                from: None,
                limit: Some(2),
            }],
            |_| {},
            |report| reports.push(report),
        )
        .await
        .unwrap();
    let rows = wait::until("both captures to reach SQL", || async {
        let mut rows = 0;
        Client::connect(dir.path())
            .await
            .unwrap()
            .sql(
                "SELECT 'asked-in-secret' AS x, url FROM captures".to_owned(),
                |answer| rows += answer.rows.len(),
            )
            .await
            .unwrap();
        (rows >= 2).then_some(rows)
    })
    .await;
    assert_eq!(rows, 2);
    let refused = Client::connect(dir.path())
        .await
        .unwrap()
        .sql("SELECT * FROM asked_in_secret".to_owned(), |_| {})
        .await;
    assert!(refused.is_err());
    let asked = Client::connect(dir.path())
        .await
        .unwrap()
        .logs(250, None)
        .await
        .unwrap();
    let status = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(asked.peer_id, status.peer_id);
    let kept: Vec<_> = owc_logs::recent(dir.path(), 250, tracing::Level::TRACE)
        .unwrap()
        .into_iter()
        .map(|e| (e.id, e.line))
        .collect();
    let sent: Vec<_> = asked
        .entries
        .iter()
        .map(|e| (e.id.clone(), e.line.clone()))
        .collect();
    assert!(
        !sent.is_empty() && kept.ends_with(&sent),
        "{sent:?} {kept:?}"
    );
    let newest = Client::connect(dir.path())
        .await
        .unwrap()
        .logs(1, None)
        .await
        .unwrap();
    assert_eq!(newest.entries, asked.entries[..1]);
    let info = Client::connect(dir.path())
        .await
        .unwrap()
        .logs(250, Some("info"))
        .await
        .unwrap();
    let errors = Client::connect(dir.path())
        .await
        .unwrap()
        .logs(250, Some("error"))
        .await
        .unwrap();
    let levels = |logs: &owc_control::RecentLogs| -> Vec<String> {
        logs.entries
            .iter()
            .map(|entry| {
                let fields: serde_json::Value = serde_json::from_str(&entry.line).unwrap();
                fields["level"].as_str().unwrap().to_owned()
            })
            .collect()
    };
    assert!(levels(&info).contains(&"INFO".to_owned()), "{info:?}");
    assert!(levels(&errors).iter().all(|level| level == "ERROR"));
    for (limit, level) in [(0, None), (251, None), (250, Some("loud"))] {
        let refused = Client::connect(dir.path())
            .await
            .unwrap()
            .logs(limit, level)
            .await;
        assert!(
            matches!(&refused, Err(ClientError::Remote(e)) if e.error_code() == ErrorCode::InvalidRequest),
            "{refused:?}"
        );
    }
    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
    let lines = written(dir.path());
    let logs = serde_json::to_string(&lines).unwrap();
    assert!(!logs.contains("secret"), "{logs}");
    let what: Vec<&str> = lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    assert_eq!(what.first(), Some(&"peer started"));
    assert_eq!(what.last(), Some(&"peer stopped"));
    let fetched = lines
        .iter()
        .filter(|line| line["message"] == "fetch")
        .count();
    assert_eq!(fetched, reports[0].captured as usize, "{logs}");
}

#[tokio::test]
async fn a_peer_that_fails_to_start_says_why_in_its_logs() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let _logs = tracing::subscriber::set_default(owc_logs::subscriber(dir.path()).unwrap());
    prepare_run_dir(dir.path()).unwrap();
    fs::write(socket_path(dir.path()), b"not a socket").unwrap();
    let error = serve(
        dir.path().to_path_buf(),
        server.fetcher(),
        std::future::pending(),
    )
    .await
    .unwrap_err();
    let lines = written(dir.path());
    let said: Vec<(&str, &str)> = lines
        .iter()
        .map(|line| {
            (
                line["level"].as_str().unwrap(),
                line["message"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(said, [("INFO", "peer started"), ("ERROR", "peer stopped")]);
    assert_eq!(lines[1]["problem"], error.as_str());
}

fn written(folder: &Path) -> Vec<serde_json::Value> {
    let mut entries = owc_logs::recent(folder, usize::MAX, tracing::Level::TRACE).unwrap();
    entries.reverse();
    entries
        .iter()
        .map(|entry| serde_json::from_str(&entry.line).unwrap())
        .collect()
}

#[tokio::test]
async fn network_reads_the_connected_peer_without_a_desktop_or_neighbours() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let data = dir.path().to_owned();
    let (finish, finished) = oneshot::channel();
    let daemon = tokio::spawn(serve(
        data,
        paced_fetcher(&server, Duration::ZERO),
        async move {
            finished.await.unwrap();
        },
    ));
    wait::peer_answers(dir.path(), &daemon).await;
    wait::complete(dir.path()).await;
    let mut client = Client::connect(dir.path()).await.unwrap();
    let status = client.check_target().await.unwrap();
    let (view, check) = client.reports_with_browser().await.unwrap();
    assert!(check.unwrap().complete());
    assert_eq!(view.connected_peer, status.peer_id);
    assert!(!view.neighbours);
    assert_eq!(view.reports.len(), 1);
    let report = &view.reports[0];
    assert_eq!(report.peer_id, status.peer_id);
    assert_eq!(report.fleet_id, status.fleet_id);
    assert_eq!(report.usage.stored_bytes, 0);
    finish.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn cli_lists_local_crawls_after_restart() {
    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();
    let start = || {
        let data = data.clone();
        let fetcher = server.fetcher();
        tokio::spawn(async move { serve(data, fetcher, std::future::pending()).await })
    };
    let cli_output = async |args: &[&str]| {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
            .arg("--data")
            .arg(root.path())
            .arg("crawl")
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let cli = async |args: &[&str]| cli_output(args).await.0;
    let saved_key = |stderr: &str| {
        stderr
            .lines()
            .find_map(|line| line.strip_prefix("crawl ")?.split_once(": saved"))
            .map(|(key, _)| key.to_owned())
            .unwrap_or_else(|| panic!("missing saved crawl line: {stderr}"))
    };
    let daemon = start();
    wait::peer_answers(&data, &daemon).await;
    let pattern = pattern_for(&server, "big.test/*");
    let missing = Client::connect(&data)
        .await
        .unwrap()
        .crawl_status("big.test/missing".into())
        .await;
    assert!(
        matches!(missing, Err(ClientError::Remote(error)) if error.error_code() == ErrorCode::CrawlNotListed)
    );
    let (_, first_err) = cli_output(&[&pattern, "--limit", "1"]).await;
    let key = saved_key(&first_err);
    let id = key.strip_prefix("big.test/").unwrap();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    wait::until("the capture to be indexed", || async {
        let status = Client::connect(&data)
            .await
            .unwrap()
            .crawl_status(key.clone())
            .await
            .unwrap();
        (status.ready_captures == 1).then_some(())
    })
    .await;
    let text = cli(&["status", &key]).await;
    let status: owc_control::CrawlStatus =
        serde_json::from_str(&cli(&["status", &key, "--json"]).await).unwrap();
    assert_eq!(status.text, text.trim());
    assert_eq!(status.captures, 1);
    assert_eq!(status.state, owc_control::CrawlState::LimitReached);
    assert!(text.contains("1 collected · 1 ready to query"));
    assert!(cli(&["list"]).await.contains(&key));
    let (_, second_err) = cli_output(&[&pattern, "--limit", "1"]).await;
    let second_key = saved_key(&second_err);
    assert_ne!(second_key, key);
    let second_id = second_key.strip_prefix("big.test/").unwrap();
    assert_eq!(second_id.len(), 32);
    assert!(second_id.bytes().all(|b| b.is_ascii_hexdigit()));
    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
    let daemon = start();
    wait::peer_answers(&data, &daemon).await;
    wait::complete(&data).await;
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(&cli(&["list", "--json"]).await).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], second_id);
    assert_eq!(rows[1], serde_json::json!(status));
    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_peer_posts_and_answers_board_requests_while_the_check_page_is_silent() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut options = checked();
    options.browsers.as_mut().unwrap().pages =
        vec![format!("http://{}/", listener.local_addr().unwrap())];
    let daemon = tokio::spawn(serve_with_options(
        dir.path().to_path_buf(),
        server.fetcher(),
        options,
        std::future::pending(),
    ));
    wait::peer_answers(dir.path(), &daemon).await;
    let client = Client::connect(dir.path()).await.unwrap();
    let (view, browser) = client.reports_with_browser().await.unwrap();
    assert!(browser.unwrap().checked_at.is_none());
    assert_eq!(view.reports.len(), 1);
    assert!(!view.reports[0].renders_pages);
    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_peer_that_has_not_rendered_a_page_holds_but_refuses_sql_and_crawls_until_it_does() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let data = dir.path().to_path_buf();
    let (page, answering) = check_page::switchable_page();
    let options = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            pages: vec![page],
            ..check_page::browsers()
        }),
        ..DaemonOptions::default()
    };
    let fetcher = server.fetcher();
    let peer_data = data.clone();
    let daemon = tokio::spawn(async move {
        serve_with_options(peer_data, fetcher, options, std::future::pending()).await
    });
    wait::peer_answers(&data, &daemon).await;
    let refused = |error: ClientError| match error {
        ClientError::Remote(error) => {
            assert_eq!(error.error_code(), ErrorCode::Incomplete);
            assert_eq!(error.message, "No internet. Connect. It unlocks by itself.");
            assert!(!error.message.contains("503"), "{}", error.message);
        }
        other => panic!("expected a refusal, got {other}"),
    };
    refused(
        Client::connect(&data)
            .await
            .unwrap()
            .sql("select 1".into(), |_| {})
            .await
            .unwrap_err(),
    );
    refused(
        Client::connect(&data)
            .await
            .unwrap()
            .query("example.test".into(), None)
            .await
            .unwrap_err(),
    );
    refused(
        Client::connect(&data)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern: pattern_for(&server, "big.test/*"),
                    from: None,
                    limit: Some(1),
                },
                |_| {},
            )
            .await
            .unwrap_err(),
    );
    let status = Client::connect(&data)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert!(!status.browser.unwrap().complete());
    wait::until("board to report no internet lock reason", || async {
        let board = Client::connect(&data).await.ok()?.reports().await.ok()?;
        (!board.reports.is_empty()
            && board.reports.iter().all(|report| {
                !report.renders_pages
                    && report.lock_reason == Some(owc_control::LockReason::NoInternet)
            }))
        .then_some(())
    })
    .await;
    answering.store(true, std::sync::atomic::Ordering::SeqCst);
    wait::complete(&data).await;
    Client::connect(&data)
        .await
        .unwrap()
        .sql("select 1".into(), |_| {})
        .await
        .unwrap();
    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn omnibox_query_handles_navigation_search_filters_cli_and_errors() {
    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();

    {
        let mut store = Store::open(&data).unwrap();
        let record_page =
            |store: &mut Store, site: &str, url: &str, at: i64, format: &str, body: &[u8]| {
                let mut record = owc_store::CaptureRecord::new(url, at, "q-daemon");
                record.http_status = Some(200);
                record.format = Some(format.into());
                store
                    .record_response(&Segment::from_key(site), record, Some(body), Some(body))
                    .unwrap();
            };
        record_page(
            &mut store,
            "example.test",
            "https://example.test/",
            1_000,
            "html",
            b"<html><head><title>Example Home</title></head><body><p>A Light in the Attic</p></body></html>",
        );
        record_page(
            &mut store,
            "example.test",
            "https://docs.example.test/guide/intro",
            2_000,
            "json",
            br#"{"title":"Guide","note":"A Light in the Attic"}"#,
        );
        record_page(
            &mut store,
            "data.test",
            "https://data.test/terms.csv",
            3_000,
            "csv",
            b"book,author\nA Light in the Attic,Shel Silverstein\n",
        );
    }

    let peer_data = data.clone();
    let fetcher = server.fetcher();
    let daemon =
        tokio::spawn(async move { serve(peer_data, fetcher, std::future::pending()).await });
    wait::peer_answers(&data, &daemon).await;
    wait::complete(&data).await;
    wait::until("captures to be searchable", || async {
        let mut count = 0i64;
        let status = Client::connect(&data)
            .await
            .unwrap()
            .sql("SELECT count(*) FROM search('attic')".into(), |part| {
                if let Some(row) = part.rows.first()
                    && let Some(Value::Integer(n)) = row.first()
                {
                    count = *n;
                }
            })
            .await;
        (status.is_ok() && count == 3).then_some(())
    })
    .await;

    let bare = Client::connect(&data)
        .await
        .unwrap()
        .query("example.test".into(), None)
        .await
        .unwrap();
    assert_eq!(bare.mode, owc_control::QueryMode::Navigation);
    assert_eq!(bare.target_url.as_deref(), Some("https://example.test/"));
    assert_eq!(bare.results.len(), 1);
    assert_eq!(bare.results[0].title.as_deref(), Some("Example Home"));

    let exact = Client::connect(&data)
        .await
        .unwrap()
        .query("https://docs.example.test/guide/intro".into(), None)
        .await
        .unwrap();
    assert_eq!(exact.mode, owc_control::QueryMode::Navigation);
    assert_eq!(exact.results.len(), 1);
    assert_eq!(exact.results[0].format, "json");

    let uncaptured = Client::connect(&data)
        .await
        .unwrap()
        .query("https://example.test/not-captured".into(), None)
        .await
        .unwrap();
    assert_eq!(uncaptured.mode, owc_control::QueryMode::Navigation);
    assert_eq!(
        uncaptured.target_url.as_deref(),
        Some("https://example.test/not-captured")
    );
    assert!(uncaptured.results.is_empty());

    let text = Client::connect(&data)
        .await
        .unwrap()
        .query(r#""light in the attic""#.into(), None)
        .await
        .unwrap();
    assert_eq!(text.mode, owc_control::QueryMode::Search);
    assert_eq!(text.results.len(), 3);
    for hit in &text.results {
        assert!(hit.snippet.as_ref().unwrap().contains("Attic"), "{hit:?}");
        assert!(hit.observed_at.starts_with("1970-01-01"), "{hit:?}");
        assert_eq!(hit.captures, 1);
    }

    let limited = Client::connect(&data)
        .await
        .unwrap()
        .query(r#""light in the attic""#.into(), Some(1))
        .await
        .unwrap();
    assert_eq!(limited.results.len(), 1);

    let filtered_site = Client::connect(&data)
        .await
        .unwrap()
        .query("site:example.test".into(), None)
        .await
        .unwrap();
    assert_eq!(filtered_site.results.len(), 2);

    let filtered_page = Client::connect(&data)
        .await
        .unwrap()
        .query("page:data.test/terms.csv".into(), None)
        .await
        .unwrap();
    assert_eq!(filtered_page.results.len(), 1);
    assert_eq!(filtered_page.results[0].url, "https://data.test/terms.csv");

    let filtered_pattern = Client::connect(&data)
        .await
        .unwrap()
        .query("pattern:*.example.test/guide/*".into(), None)
        .await
        .unwrap();
    assert_eq!(filtered_pattern.results.len(), 1);
    assert_eq!(
        filtered_pattern.results[0].url,
        "https://docs.example.test/guide/intro"
    );

    let empty_err = Client::connect(&data)
        .await
        .unwrap()
        .query("   ".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(empty_err, ClientError::Remote(_)));

    let bad_pattern = Client::connect(&data)
        .await
        .unwrap()
        .query("pattern:*example.test/*".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(bad_pattern, ClientError::Remote(_)));

    let cli_json = tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
        .arg("--data")
        .arg(root.path())
        .args([
            "query",
            "--json",
            "--limit",
            "2",
            "site:example.test",
            "attic",
        ])
        .output()
        .await
        .unwrap();
    assert!(cli_json.status.success(), "{cli_json:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&cli_json.stdout).unwrap();
    assert_eq!(parsed["mode"], "search");
    assert_eq!(parsed["results"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["coverage"]["answered"], 1);
    assert_eq!(parsed["coverage"]["expected"], 1);
    assert_eq!(parsed["coverage"]["indexingUncertain"], false);

    let cli_empty_nav = tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
        .arg("--data")
        .arg(root.path())
        .args(["query", "https://example.test/not-captured"])
        .output()
        .await
        .unwrap();
    assert!(cli_empty_nav.status.success(), "{cli_empty_nav:?}");
    let stdout = String::from_utf8(cli_empty_nav.stdout).unwrap();
    assert!(
        stdout.contains("No captures of https://example.test/not-captured in the network yet."),
        "{stdout}"
    );
    assert!(stdout.contains("1 of 1 peers answered."), "{stdout}");

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn browser_sandbox_command_updates_marker_and_wakes_recheck_immediately() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let data = dir.path().to_path_buf();
    let browser_home = short_tempdir();
    let version = owc_browser::pin().version;
    std::os::unix::fs::symlink(
        check_page::browser_home().join(version),
        browser_home.path().join(version),
    )
    .unwrap();
    let marker = browser_home.path().join(".allow-no-sandbox");
    let (page, answering) = check_page::switchable_page();
    let options = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            home: browser_home.path().to_path_buf(),
            archives: String::new(),
            pages: vec![page],
            allow_no_sandbox: false,
        }),
        ..DaemonOptions::default()
    };
    let fetcher = server.fetcher();
    let peer_data = data.clone();
    let daemon = tokio::spawn(async move {
        serve_with_options(peer_data, fetcher, options, std::future::pending()).await
    });
    wait::peer_answers(&data, &daemon).await;

    wait::until("first browser check to fail", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        let browser = status.browser?;
        (browser.checked_at.is_some() && browser.lock.is_some()).then_some(())
    })
    .await;

    let mut missing = Request::browser_sandbox(true);
    missing.allow_no_sandbox = None;
    let mut raw = UnixStream::connect(socket_path(&data)).await.unwrap();
    write_frame(&mut raw, &missing).await.unwrap();
    let invalid: Response = read_frame(&mut raw).await.unwrap().unwrap();
    assert_eq!(
        invalid.error.unwrap().error_code(),
        ErrorCode::InvalidRequest
    );

    answering.store(true, std::sync::atomic::Ordering::SeqCst);
    let woke = std::time::Instant::now();
    let allowed = Client::connect(&data)
        .await
        .unwrap()
        .set_browser_sandbox(true)
        .await
        .unwrap();
    assert!(allowed.allow_no_sandbox);
    assert!(marker.is_file());

    let ready = wait::until("peer to complete after immediate recheck", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        let browser = status.browser?;
        (browser.complete() && browser.allow_no_sandbox && !browser.sandbox_blocked)
            .then_some(browser)
    })
    .await;
    assert!(
        woke.elapsed() < Duration::from_secs(4),
        "expected immediate recheck without waiting for backoff, took {:?}",
        woke.elapsed()
    );
    assert!(ready.allow_no_sandbox);
    assert!(!ready.sandbox_blocked);

    answering.store(false, std::sync::atomic::Ordering::SeqCst);
    let required = Client::connect(&data)
        .await
        .unwrap()
        .set_browser_sandbox(false)
        .await
        .unwrap();
    assert!(!required.allow_no_sandbox);
    assert!(!marker.exists());

    let rechecked = wait::until("peer to recheck after requiring sandbox", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        let browser = status.browser?;
        (!browser.complete() && browser.lock.is_some() && !browser.allow_no_sandbox)
            .then_some(browser)
    })
    .await;
    assert!(!rechecked.allow_no_sandbox);

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn views_control_sql_and_cli_work_end_to_end() {
    use owc_control::{DeleteViewRequest, SaveViewRequest, ViewInfo};
    use std::collections::BTreeMap;

    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();

    {
        let mut store = Store::open(&data).unwrap();
        let mut record = owc_store::CaptureRecord::new("https://example.test/", 1_000, "v-daemon");
        record.http_status = Some(200);
        record.format = Some("html".into());
        let body = b"<html><head><title>Example</title></head><body>Hello</body></html>";
        store
            .record_response(
                &Segment::from_key("example.test"),
                record,
                Some(body.as_slice()),
                Some(body.as_slice()),
            )
            .unwrap();
    }

    let peer_data = data.clone();
    let fetcher = server.fetcher();
    let daemon =
        tokio::spawn(async move { serve(peer_data, fetcher, std::future::pending()).await });
    wait::peer_answers(&data, &daemon).await;
    wait::complete(&data).await;
    wait::until("capture to be indexed", || async {
        let mut count = 0i64;
        let status = Client::connect(&data)
            .await
            .unwrap()
            .sql("SELECT count(*) FROM pages".into(), |part| {
                if let Some(row) = part.rows.first()
                    && let Some(Value::Integer(n)) = row.first()
                {
                    count = *n;
                }
            })
            .await;
        (status.is_ok() && count == 1).then_some(())
    })
    .await;

    for missing in [
        {
            let mut req = Request::save_view(SaveViewRequest {
                name: "x".into(),
                sql: "SELECT 1".into(),
                description: String::new(),
                column_descriptions: BTreeMap::new(),
                dry_run: true,
                create_only: false,
            });
            req.save_view = None;
            req
        },
        {
            let mut req = Request::delete_view(DeleteViewRequest {
                name: "x".into(),
                cascade: false,
            });
            req.delete_view = None;
            req
        },
    ] {
        let mut raw = UnixStream::connect(socket_path(&data)).await.unwrap();
        write_frame(&mut raw, &missing).await.unwrap();
        let response: Response = read_frame(&mut raw).await.unwrap().unwrap();
        let err = response.error.unwrap();
        assert_eq!(err.error_code(), ErrorCode::InvalidRequest);
    }

    assert!(
        Client::connect(&data)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap()
            .is_empty()
    );

    let dry = Client::connect(&data)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "site_pages".into(),
            sql: "SELECT site, url FROM pages".into(),
            description: "Captured pages by site".into(),
            column_descriptions: BTreeMap::from([("site".into(), "Canonical site".into())]),
            dry_run: true,
            create_only: true,
        })
        .await
        .unwrap();
    assert_eq!(dry.name, "site_pages");
    assert_eq!(dry.columns.len(), 2);
    assert_eq!(
        dry.columns[0].description.as_deref(),
        Some("Canonical site")
    );
    assert!(
        Client::connect(&data)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap()
            .is_empty()
    );

    let saved = Client::connect(&data)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "site_pages".into(),
            sql: "SELECT site, url FROM pages".into(),
            description: "Captured pages by site".into(),
            column_descriptions: BTreeMap::from([("site".into(), "Canonical site".into())]),
            dry_run: false,
            create_only: true,
        })
        .await
        .unwrap();
    assert_eq!(saved.name, "site_pages");

    for dry_run in [true, false] {
        let dup_err = Client::connect(&data)
            .await
            .unwrap()
            .save_view(SaveViewRequest {
                name: "site_pages".into(),
                sql: "SELECT site, url FROM pages".into(),
                description: "Duplicate".into(),
                column_descriptions: BTreeMap::new(),
                dry_run,
                create_only: true,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&dup_err, ClientError::Remote(e) if e.error_code() == ErrorCode::InvalidRequest && e.message.contains("already exists")),
            "dry_run={dry_run}: {dup_err:?}"
        );
    }

    let replaced = Client::connect(&data)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "site_pages".into(),
            sql: "SELECT site, url FROM pages".into(),
            description: "Captured pages by site (updated)".into(),
            column_descriptions: BTreeMap::from([("site".into(), "Canonical site".into())]),
            dry_run: false,
            create_only: false,
        })
        .await
        .unwrap();
    assert_eq!(replaced.description, "Captured pages by site (updated)");

    let dependent = Client::connect(&data)
        .await
        .unwrap()
        .save_view(SaveViewRequest {
            name: "site_counts".into(),
            sql: "SELECT site, count(*) AS page_count FROM views.site_pages GROUP BY site".into(),
            description: "Page counts per site".into(),
            column_descriptions: BTreeMap::from([(
                "page_count".into(),
                "Number of captured pages".into(),
            )]),
            dry_run: false,
            create_only: true,
        })
        .await
        .unwrap();
    assert_eq!(dependent.uses, vec!["site_pages"]);
    assert!(dependent.used_by.is_empty());

    let listed = Client::connect(&data)
        .await
        .unwrap()
        .list_views()
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    let base_info = listed.iter().find(|v| v.name == "site_pages").unwrap();
    assert_eq!(base_info.used_by, vec!["site_counts"]);

    let mut show_rows = Vec::new();
    Client::connect(&data)
        .await
        .unwrap()
        .sql("SHOW TABLES".into(), |part| show_rows.extend(part.rows))
        .await
        .unwrap();
    let view_tables: Vec<(String, String)> = show_rows
        .iter()
        .filter_map(|row| match (row.get(1), row.get(2)) {
            (Some(Value::Text(schema)), Some(Value::Text(table))) if schema == "views" => {
                Some((schema.clone(), table.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(
        view_tables.contains(&("views".into(), "site_pages".into())),
        "{show_rows:?}"
    );
    assert!(
        view_tables.contains(&("views".into(), "site_counts".into())),
        "{show_rows:?}"
    );

    let mut describe_cols = Vec::new();
    Client::connect(&data)
        .await
        .unwrap()
        .sql("DESCRIBE views.site_pages".into(), |part| {
            for row in part.rows {
                if let Some(Value::Text(col)) = row.first() {
                    describe_cols.push(col.clone());
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(describe_cols, vec!["site", "url"]);

    let mut query_rows = Vec::new();
    Client::connect(&data)
        .await
        .unwrap()
        .sql(
            "SELECT site, page_count FROM views.site_counts ORDER BY site".into(),
            |part| query_rows.extend(part.rows),
        )
        .await
        .unwrap();
    assert_eq!(
        query_rows,
        vec![vec![Value::Text("example.test".into()), Value::Integer(1)]]
    );

    for ddl in [
        "CREATE VIEW views.illegal AS SELECT 1",
        "DROP VIEW views.site_pages",
    ] {
        let rejected = Client::connect(&data)
            .await
            .unwrap()
            .sql(ddl.into(), |_| {})
            .await
            .unwrap_err();
        assert!(
            matches!(&rejected, ClientError::Remote(error) if error.error_code() == ErrorCode::InvalidRequest),
            "{ddl}: {rejected:?}"
        );
    }

    let blocked = Client::connect(&data)
        .await
        .unwrap()
        .delete_view(DeleteViewRequest {
            name: "site_pages".into(),
            cascade: false,
        })
        .await
        .unwrap_err();
    match blocked {
        ClientError::Remote(error) => {
            assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
            assert!(
                error.message.contains("site_counts"),
                "expected dependent view name in error: {}",
                error.message
            );
        }
        other => panic!("expected remote error, got {other}"),
    }

    let deleted = Client::connect(&data)
        .await
        .unwrap()
        .delete_view(DeleteViewRequest {
            name: "site_pages".into(),
            cascade: true,
        })
        .await
        .unwrap();
    assert_eq!(deleted.len(), 2);
    assert!(deleted.contains(&"site_pages".into()));
    assert!(deleted.contains(&"site_counts".into()));
    assert!(
        Client::connect(&data)
            .await
            .unwrap()
            .list_views()
            .await
            .unwrap()
            .is_empty()
    );

    let run_cli = async |args: &[&str]| {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
            .arg("--data")
            .arg(root.path())
            .arg("view")
            .args(args)
            .output()
            .await
            .unwrap()
    };

    let empty_list = run_cli(&["list"]).await;
    assert!(empty_list.status.success(), "{empty_list:?}");
    assert_eq!(
        String::from_utf8(empty_list.stdout).unwrap().trim(),
        "No views saved yet."
    );

    let dry_cli = run_cli(&[
        "save",
        "cli_view",
        "SELECT site FROM pages",
        "--description",
        "Sites captured",
        "--column",
        "site=Canonical site",
        "--dry-run",
    ])
    .await;
    assert!(dry_cli.status.success(), "{dry_cli:?}");
    let dry_stdout = String::from_utf8(dry_cli.stdout).unwrap();
    assert!(
        dry_stdout.contains("Dry run passed — view not saved."),
        "{dry_stdout}"
    );
    assert!(dry_stdout.contains("views.cli_view"), "{dry_stdout}");

    let dry_json_cli = run_cli(&[
        "save",
        "cli_view",
        "SELECT site FROM pages",
        "--dry-run",
        "--json",
    ])
    .await;
    assert!(dry_json_cli.status.success(), "{dry_json_cli:?}");
    let dry_json: serde_json::Value = serde_json::from_slice(&dry_json_cli.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["name"], "cli_view");

    let save_cli = run_cli(&[
        "save",
        "cli_view",
        "SELECT site FROM pages",
        "--description",
        "Sites captured",
        "--column",
        "site=Canonical site",
        "--json",
    ])
    .await;
    assert!(save_cli.status.success(), "{save_cli:?}");
    let saved_json: ViewInfo = serde_json::from_slice(&save_cli.stdout).unwrap();
    assert_eq!(saved_json.name, "cli_view");

    let overwrite_refused = run_cli(&[
        "save",
        "cli_view",
        "SELECT site FROM pages",
        "--description",
        "No replace flag",
    ])
    .await;
    assert!(!overwrite_refused.status.success());
    assert!(
        String::from_utf8(overwrite_refused.stderr)
            .unwrap()
            .contains("already exists")
    );

    let overwrite_ok = run_cli(&[
        "save",
        "cli_view",
        "SELECT site FROM pages",
        "--description",
        "Sites captured",
        "--column",
        "site=Canonical site",
        "--replace",
    ])
    .await;
    assert!(overwrite_ok.status.success(), "{overwrite_ok:?}");

    let show_cli = run_cli(&["show", "views.cli_view"]).await;
    assert!(show_cli.status.success(), "{show_cli:?}");
    let show_stdout = String::from_utf8(show_cli.stdout).unwrap();
    assert!(show_stdout.contains("views.cli_view"), "{show_stdout}");
    assert!(show_stdout.contains("Canonical site"), "{show_stdout}");

    let missing_cli = run_cli(&["show", "missing_view"]).await;
    assert!(!missing_cli.status.success());
    assert!(
        String::from_utf8(missing_cli.stderr)
            .unwrap()
            .contains("view 'missing_view' not found")
    );

    let list_cli = run_cli(&["list"]).await;
    assert!(list_cli.status.success(), "{list_cli:?}");
    let list_stdout = String::from_utf8(list_cli.stdout).unwrap();
    assert!(list_stdout.contains("views.cli_view"), "{list_stdout}");
    assert!(list_stdout.contains("Sites captured"), "{list_stdout}");

    let delete_cli = run_cli(&["delete", "views.cli_view"]).await;
    assert!(delete_cli.status.success(), "{delete_cli:?}");
    assert_eq!(
        String::from_utf8(delete_cli.stdout).unwrap().trim(),
        "Deleted: views.cli_view"
    );

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn internet_drop_brief_blip_does_not_lock_while_sustained_drop_locks_and_unlocks() {
    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();

    let (page, answering) = check_page::switchable_page();
    answering.store(true, std::sync::atomic::Ordering::SeqCst);
    let options = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            pages: vec![page],
            ..check_page::browsers()
        }),
        online_check: owc::daemon::OnlineCheck {
            probe_interval: Duration::from_millis(50),
            retry_interval: Duration::from_millis(50),
            lock_after: Duration::from_millis(400),
            probe_timeout: Duration::from_millis(500),
            clock_retry_interval: Duration::from_secs(60),
        },
        ..DaemonOptions::default()
    };
    let fetcher = server.fetcher();
    let peer_data = data.clone();
    let daemon = tokio::spawn(async move {
        serve_with_options(peer_data, fetcher, options, std::future::pending()).await
    });
    wait::peer_answers(&data, &daemon).await;
    wait::complete(&data).await;

    Client::connect(&data)
        .await
        .unwrap()
        .sql("SELECT 1".into(), |_| {})
        .await
        .unwrap();

    answering.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(120)).await;
    answering.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(120)).await;

    let status = Client::connect(&data)
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert!(status.is_complete(), "{status:?}");
    assert_eq!(status.effective_lock(), None);
    Client::connect(&data)
        .await
        .unwrap()
        .sql("SELECT 1".into(), |_| {})
        .await
        .unwrap();

    answering.store(false, std::sync::atomic::Ordering::SeqCst);
    let locked = wait::until("peer to lock after sustained internet drop", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        let lock = status.effective_lock()?;
        (lock.reason == owc_control::LockReason::NoInternet).then_some(lock)
    })
    .await;
    assert_eq!(locked, owc_control::PeerLock::no_internet());

    let run_cli = |args: &[&str]| {
        let root_path = root.path().to_path_buf();
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        async move {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
                .arg("--data")
                .arg(&root_path)
                .args(&args)
                .output()
                .await
                .unwrap()
        }
    };

    for args in [
        &["sql", "SELECT 1"][..],
        &["query", "example.test"][..],
        &["crawl", &pattern_for(&server, "big.test/*"), "--limit", "1"][..],
    ] {
        let output = run_cli(args).await;
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            stderr.trim(),
            format!("owc: {}", locked.refusal()),
            "{args:?}"
        );
        assert!(!stderr.contains("503"), "{stderr}");
        assert!(!stderr.contains("ERR_"), "{stderr}");
    }

    let status_out = run_cli(&["status", "--json"]).await;
    assert!(status_out.status.success(), "{status_out:?}");
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["peer"]["complete"], false);
    assert_eq!(status_json["peer"]["lock"]["reason"], "noInternet");
    assert_eq!(status_json["peer"]["lock"]["title"], "No internet");
    assert_eq!(
        status_json["peer"]["lock"]["advice"],
        "Connect. It unlocks by itself."
    );

    answering.store(true, std::sync::atomic::Ordering::SeqCst);
    wait::until(
        "peer to unlock automatically when internet returns",
        || async {
            let status = Client::connect(&data).await.ok()?.status().await.ok()?;
            status.is_complete().then_some(())
        },
    )
    .await;

    let sql_ok = run_cli(&["sql", "SELECT 1"]).await;
    assert!(sql_ok.status.success(), "{sql_ok:?}");

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn missing_browser_locks_with_browser_broken_and_refuses_cli_without_raw_errors() {
    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();

    let empty_browser_home = short_tempdir();
    let options = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            home: empty_browser_home.path().to_path_buf(),
            archives: empty_browser_home
                .path()
                .join("missing")
                .to_string_lossy()
                .into_owned(),
            pages: vec![check_page::check_page().to_owned()],
            allow_no_sandbox: false,
        }),
        ..DaemonOptions::default()
    };
    let fetcher = server.fetcher();
    let peer_data = data.clone();
    let daemon = tokio::spawn(async move {
        serve_with_options(peer_data, fetcher, options, std::future::pending()).await
    });
    wait::peer_answers(&data, &daemon).await;

    let lock = wait::until("peer to lock with browser broken", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        status.effective_lock()
    })
    .await;
    assert_eq!(lock, owc_control::PeerLock::browser_broken());

    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
        .arg("--data")
        .arg(root.path())
        .args(["sql", "SELECT 1"])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.trim(), format!("owc: {}", lock.refusal()));
    assert!(!stderr.contains("missing/"), "{stderr}");

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn missing_clock_reading_keeps_retrying_until_confirmed() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let server = TestServer::start().await;
    let root = short_tempdir();
    let data = owc_control::peer_dir(root.path());
    fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let send_date = Arc::new(AtomicBool::new(false));
    let send_date_flag = Arc::clone(&send_date);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let body = "<!doctype html><h1>OWC clock retry test</h1>";
            let date_header = if send_date_flag.load(Ordering::SeqCst) {
                format!(
                    "Date: {}\r\n",
                    chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT")
                )
            } else {
                String::new()
            };
            let _ = write!(
                &stream,
                "HTTP/1.1 200 OK\r\n{date_header}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    let options = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            pages: vec![format!("http://{address}/")],
            ..check_page::browsers()
        }),
        online_check: owc::daemon::OnlineCheck {
            probe_interval: Duration::from_secs(60),
            retry_interval: Duration::from_millis(50),
            lock_after: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(2),
            clock_retry_interval: Duration::from_millis(100),
        },
        ..DaemonOptions::default()
    };
    let fetcher = server.fetcher();
    let peer_data = data.clone();
    let daemon = tokio::spawn(async move {
        serve_with_options(peer_data, fetcher, options, std::future::pending()).await
    });
    wait::peer_answers(&data, &daemon).await;

    wait::until("peer to complete with unconfirmed clock", || async {
        let status = Client::connect(&data).await.ok()?.status().await.ok()?;
        let browser = status.browser?;
        (browser.complete()
            && browser.problem.as_deref() == Some("This computer's clock could not be checked."))
        .then_some(())
    })
    .await;

    send_date.store(true, Ordering::SeqCst);

    wait::until(
        "peer to retry and confirm clock once Date header appears",
        || async {
            let status = Client::connect(&data).await.ok()?.status().await.ok()?;
            let browser = status.browser?;
            (browser.complete() && browser.problem.is_none()).then_some(())
        },
    )
    .await;

    Client::connect(&data).await.unwrap().stop().await.unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn wrong_clock_peer_reports_wrong_clock_on_another_peers_board() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use tokio::process::Command;

    let server = TestServer::start().await;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let body = "<!doctype html><h1>OWC wrong clock test</h1>";
            let past = (chrono::Utc::now() - chrono::Duration::hours(2))
                .format("%a, %d %b %Y %H:%M:%S GMT");
            let _ = write!(
                &stream,
                "HTTP/1.1 200 OK\r\nDate: {past}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    let root_a = short_tempdir();
    let data_a = owc_control::peer_dir(root_a.path());
    fs::create_dir(&data_a).unwrap();
    Network::new(None).unwrap().initialise(&data_a).unwrap();

    let options_a = DaemonOptions {
        browsers: Some(owc_browser::Browsers {
            pages: vec![format!("http://{address}/")],
            ..check_page::browsers()
        }),
        ..DaemonOptions::default()
    };
    let daemon_a = tokio::spawn(serve_with_options(
        data_a.clone(),
        server.fetcher(),
        options_a,
        std::future::pending(),
    ));
    wait::peer_answers(&data_a, &daemon_a).await;

    let peer_a_id = Client::connect(&data_a)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    let ticket = Client::connect(&data_a)
        .await
        .unwrap()
        .invite(None)
        .await
        .unwrap();

    let root_b = short_tempdir();
    let data_b = owc_control::peer_dir(root_b.path());
    fs::create_dir(&data_b).unwrap();
    Network::join(&ticket)
        .unwrap()
        .network
        .initialise(&data_b)
        .unwrap();
    let daemon_b = tokio::spawn(serve(
        data_b.clone(),
        server.fetcher(),
        std::future::pending(),
    ));
    wait::peer_answers(&data_b, &daemon_b).await;
    wait::complete(&data_b).await;

    wait::until(
        "peer B to see peer A locked for wrong clock on the board",
        || async {
            let view = Client::connect(&data_b).await.ok()?.reports().await.ok()?;
            view.reports
                .iter()
                .find(|report| report.peer_id == peer_a_id)
                .filter(|report| {
                    !report.renders_pages
                        && report.lock_reason == Some(owc_control::LockReason::WrongClock)
                })
                .map(|_| ())
        },
    )
    .await;

    let board_cmd = Command::new(env!("CARGO_BIN_EXE_owc"))
        .args(["--data", root_b.path().to_str().unwrap(), "board"])
        .output()
        .await
        .unwrap();
    assert!(board_cmd.status.success(), "{board_cmd:?}");
    let board_text = String::from_utf8(board_cmd.stdout).unwrap();
    assert!(
        board_text.contains(&format!("{}  ! wrong clock", &peer_a_id[..12])),
        "{board_text}"
    );
    assert!(!board_text.contains("cannot render pages"), "{board_text}");

    let json_cmd = Command::new(env!("CARGO_BIN_EXE_owc"))
        .args(["--data", root_b.path().to_str().unwrap(), "board", "--json"])
        .output()
        .await
        .unwrap();
    assert!(json_cmd.status.success(), "{json_cmd:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&json_cmd.stdout).unwrap();
    let entry = parsed["board"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["peerId"] == peer_a_id)
        .unwrap();
    assert_eq!(entry["rendersPages"], false);
    assert_eq!(entry["lockReason"], "wrongClock");

    Client::connect(&data_b)
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    Client::connect(&data_a)
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon_b.await.unwrap().unwrap();
    daemon_a.await.unwrap().unwrap();
}
