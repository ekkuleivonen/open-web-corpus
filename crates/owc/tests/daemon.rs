#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use owc::daemon::{DEFAULT_WRITE_TIMEOUT, DaemonOptions, serve, serve_with_options};
use owc::network::{Network, Protection};
use owc_control::{
    Client, ClientError, CrawlArgs, ErrorCode, PROTOCOL_VERSION, Request, Response, Value,
    prepare_run_dir, read_frame, socket_path, write_frame,
};
use owc_crawl::file::{CrawlFile, State};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::{ParseLimits, ParseProgram};
use owc_store::{Part, Store, snapshot};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

fn parse_program() -> ParseProgram {
    ParseProgram::new(env!("CARGO_BIN_EXE_owc"), ParseLimits::default())
}

fn short_dir() -> tempfile::TempDir {
    peer_dir(Protection::default())
}

fn peer_dir(protection: Protection) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    Network::create(None, protection)
        .unwrap()
        .initialise(dir.path())
        .unwrap();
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

async fn wait_capped(data: &Path) {
    wait::until("the crawl to end capped", || async {
        let status = Client::connect(data).await.unwrap().status().await.unwrap();
        let files = CrawlFile::all(data).unwrap();
        (status.active_crawls == 0 && files.len() == 1 && files[0].state == State::Capped)
            .then_some(())
    })
    .await
}

async fn local_inputs(data: &Path, site: &str, count: u64) -> owc_control::parsed::Plan {
    wait::until("the captures to reach the local index", || async {
        let plan = Client::connect(data)
            .await
            .unwrap()
            .parsed(owc_control::parsed::Selection::Site(site.into()), true)
            .await
            .unwrap();
        (plan.views.iter().map(|v| v.committed).sum::<u64>() >= count).then_some(plan)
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
        serve(data, fetcher, parse_program(), async {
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
    assert_ne!(reports[0].crawl, reports[1].crawl);
    assert!(reports.iter().all(|report| report.captured == 5));
    assert_eq!(events.len(), 10);

    let idle = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(idle.active_crawls, 0);
    let plan = local_inputs(dir.path(), "small.co.uk", 5).await;
    assert!(plan.indexes.is_empty());
    assert_eq!(plan.views.len(), 1);
    assert_eq!(plan.views[0].committed, 5);
    assert_eq!(plan.views[0].available, [idle.peer_id]);
    let shared = wait::until("parsed heads to be served", || async {
        let plan = Client::connect(dir.path())
            .await
            .unwrap()
            .parsed(
                owc_control::parsed::Selection::Site("small.co.uk".into()),
                false,
            )
            .await
            .unwrap();
        (!plan.incomplete
            && !plan.indexes.is_empty()
            && plan.views.first().is_some_and(|view| view.parsed == 5))
        .then_some(plan)
    })
    .await;
    assert_eq!(shared.views[0].parsed, 5);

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
            .captures(&Part::whole_site("small.co.uk"))
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        store.captures(&Part::whole_site("big.test")).unwrap().len(),
        5
    );
}

#[tokio::test]
async fn same_pattern_concurrent_crawl_does_not_resume_active_crawl() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(30));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let pattern = pattern_for(&server, "big.test/*");
    let data_a = dir.path().to_path_buf();
    let pattern_a = pattern.clone();
    let crawl_a = tokio::spawn(async move {
        Client::connect(&data_a)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern: pattern_a,
                    from: None,
                    limit: Some(4),
                },
                |_| {},
            )
            .await
            .unwrap()
    });
    let data_b = dir.path().to_path_buf();
    let crawl_b = tokio::spawn(async move {
        Client::connect(&data_b)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern,
                    from: None,
                    limit: Some(4),
                },
                |_| {},
            )
            .await
            .unwrap()
    });

    let (report_a, report_b) = tokio::time::timeout(Duration::from_secs(20), async {
        (crawl_a.await.unwrap(), crawl_b.await.unwrap())
    })
    .await
    .expect("both crawls should take turns on the same site");
    assert_ne!(report_a.crawl, report_b.crawl);
    assert!(!report_a.carried_on);
    assert!(!report_b.carried_on);
    assert_eq!(report_a.captured, 4);
    assert_eq!(report_b.captured, 4);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn client_disconnect_leaves_crawl_running_to_completion() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(20));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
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
    assert!(first.capture.is_some());
    drop(raw);

    wait_capped(dir.path()).await;

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store.captures(&Part::whole_site("big.test")).unwrap().len(),
        4
    );
}

#[tokio::test]
async fn interrupting_the_crawl_request_retires_it_without_stopping_the_peer() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let peer = tokio::spawn(serve(
        dir.path().to_owned(),
        paced_fetcher(&server, Duration::from_secs(1)),
        parse_program(),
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
        matches!(result, Err(ClientError::Remote(e)) if e.error_code() == ErrorCode::Cancelled && e.message == "crawl cancelled")
    );
    let db = owc_crawl::index::Index::read(dir.path()).unwrap().unwrap();
    let summary = &db.summaries().unwrap()[0];
    assert_eq!(summary.status(), "cancelled");
    assert!((1..10).contains(&summary.archived));
    assert!(summary.finished_at.is_some());
    assert!(
        fs::read_dir(dir.path().join("crawls"))
            .unwrap()
            .next()
            .is_none()
    );
    stop(dir.path(), peer).await;
}

#[tokio::test]
async fn stop_cancels_active_crawl_without_faking_done_and_resumes_on_restart() {
    let server = TestServer::start().await;
    let dir = peer_dir(Protection {
        max_age_seconds: 1.try_into().unwrap(),
        ..Default::default()
    });
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(60));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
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

    let files = CrawlFile::all(dir.path()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].state, State::Running);

    let (_shutdown_tx2, shutdown_rx2) = oneshot::channel::<()>();
    let data2 = dir.path().to_path_buf();
    let fetcher2 = server.fetcher();
    let daemon2 = tokio::spawn(async move {
        serve(data2, fetcher2, parse_program(), async {
            let _ = shutdown_rx2.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon2).await;

    let after = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(before.peer_id, after.peer_id);
    assert_eq!(before.network_id, after.network_id);
    let resumed = Client::connect(dir.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern,
                from: None,
                limit: Some(10),
            },
            |_| {},
        )
        .await
        .unwrap();
    assert!(resumed.carried_on);
    assert_eq!(resumed.crawl, files[0].id);
    assert_eq!(resumed.captured, 10);
    local_inputs(dir.path(), "big.test", 10).await;

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon2.await.unwrap().unwrap();

    let store = Store::open(dir.path()).unwrap();
    let stored = store.captures(&Part::whole_site("big.test")).unwrap();
    let endpoint: iroh::EndpointId = after.peer_id.parse().unwrap();
    assert!(
        stored
            .iter()
            .all(|c| &*c.record.peer == endpoint.as_bytes())
    );
    assert_eq!(store.verify().unwrap(), 10);
    let unique: BTreeSet<&str> = stored
        .iter()
        .map(|entry| entry.record.url.as_str())
        .collect();
    assert_eq!(stored.len(), 10);
    assert_eq!(unique.len(), 10);
}

#[tokio::test]
async fn protocol_errors_fail_cleanly_without_stopping_daemon() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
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
            crawls: None,
            sql: None,
            parsed: None,
            logs: None,
            peer_id: None,
            fleet: None,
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
            crawls: None,
            sql: None,
            parsed: None,
            logs: None,
            peer_id: None,
            fleet: None,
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
    assert!(CrawlFile::all(dir.path()).unwrap().is_empty());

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
        serve(data, fetcher, parse_program(), async {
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
async fn stalled_socket_subscriber_is_disconnected_and_crawl_finishes() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon = tokio::spawn(async move {
        serve_with_options(
            data,
            fetcher,
            parse_program(),
            DaemonOptions {
                progress_capacity: 1,
                write_timeout: DEFAULT_WRITE_TIMEOUT,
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

    wait_capped(dir.path()).await;

    let mut saw_eof = false;
    let read_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < read_deadline {
        match tokio::time::timeout(
            Duration::from_millis(200),
            read_frame::<_, Response>(&mut stalled),
        )
        .await
        {
            Ok(Ok(None)) => {
                saw_eof = true;
                break;
            }
            Ok(Ok(Some(_))) => {}
            Ok(Err(_)) => {
                saw_eof = true;
                break;
            }
            Err(_) => break,
        }
    }
    assert!(saw_eof, "stalled subscriber socket was never closed");

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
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
            parse_program(),
            DaemonOptions {
                write_timeout: Duration::from_millis(50),
                ..DaemonOptions::default()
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
            |part| {
                if rows == 0 {
                    std::thread::sleep(Duration::from_millis(500));
                }
                rows += part.rows.len();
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
    let owc_control::QueryStatus::Local(pending) = status else {
        panic!("unexpected shared coverage")
    };
    match rows[0][0] {
        Value::Integer(count) => (count, pending),
        ref other => panic!("{other:?}"),
    }
}

fn hanging_parse_program(dir: &Path, started: &Path) -> ParseProgram {
    let hang = wait::LONGEST_WAIT.saturating_mul(4);
    let path = dir.join("hanging-parser");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ntouch '{}'\nexec sleep {}\n",
            started.display(),
            hang.as_secs()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    ParseProgram::new(
        path,
        ParseLimits {
            time: hang,
            ..ParseLimits::default()
        },
    )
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
    let programs = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let part = Part::whole_site("example.com");
    let mut record = owc_store::CaptureRecord::new("https://example.com/", 1, "r1");
    record.format = Some("html".to_owned());
    record.http_status = Some(200);
    let body = Some(b"<a href=/next>next</a>".as_slice());
    store.record_response(&part, record, body, body).unwrap();
    store.finish_index(&part).unwrap();
    drop(store);

    let started = programs.path().join("started");
    let data = dir.path().to_path_buf();
    let program = hanging_parse_program(programs.path(), &started);
    let daemon =
        tokio::spawn(
            async move { serve(data, Fetcher::new(), program, std::future::pending()).await },
        );
    wait::until("the parse program to start", || async {
        started.exists().then_some(())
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
        "the peer did not answer while it built rows: the parse program had ended"
    );
    stop(dir.path(), daemon).await;

    let data = dir.path().to_path_buf();
    let daemon = tokio::spawn(async move {
        serve(
            data,
            Fetcher::new(),
            parse_program(),
            std::future::pending(),
        )
        .await
    });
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
    let data = dir.path().to_path_buf();
    let fetcher = server.fetcher();
    let daemon =
        tokio::spawn(
            async move { serve(data, fetcher, parse_program(), std::future::pending()).await },
        );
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
        .logs(250)
        .await
        .unwrap();
    let status = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    assert_eq!(asked.peer_id, status.peer_id);
    let kept: Vec<_> = owc_logs::recent(dir.path(), 250)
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
        .logs(1)
        .await
        .unwrap();
    assert_eq!(newest.entries, asked.entries[..1]);
    for limit in [0, 251] {
        let refused = Client::connect(dir.path()).await.unwrap().logs(limit).await;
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
        .map(|line| line["what"].as_str().unwrap())
        .collect();
    assert_eq!(what.first(), Some(&"peer_started"));
    assert_eq!(what.last(), Some(&"peer_stopped"));
    let fetched = lines
        .iter()
        .filter(|line| line["what"] == "fetch" && line["crawl"] == reports[0].crawl.as_str())
        .count();
    assert_eq!(fetched, 2, "{logs}");
}

#[tokio::test]
async fn a_peer_that_fails_to_start_says_why_in_its_logs() {
    let server = TestServer::start().await;
    let dir = short_dir();
    prepare_run_dir(dir.path()).unwrap();
    fs::write(socket_path(dir.path()), b"not a socket").unwrap();
    let error = serve(
        dir.path().to_path_buf(),
        server.fetcher(),
        parse_program(),
        std::future::pending(),
    )
    .await
    .unwrap_err();
    let lines = written(dir.path());
    let what: Vec<&str> = lines
        .iter()
        .map(|line| line["what"].as_str().unwrap())
        .collect();
    assert_eq!(what, ["peer_started", "peer_stopped"]);
    assert_eq!(lines[1]["problem"], error.as_str());
}

async fn running(server: &TestServer, data: &Path) -> JoinHandle<Result<(), String>> {
    let peer = tokio::spawn(serve(
        data.to_owned(),
        server.fetcher(),
        parse_program(),
        std::future::pending(),
    ));
    wait::peer_answers(data, &peer).await;
    peer
}

#[tokio::test]
async fn an_unconfirmed_crawl_checks_the_same_capture_instead_of_fetching_again() {
    use owc::network::Membership;
    let server = TestServer::start().await;
    let b = short_dir();
    let a = tempfile::tempdir_in("/tmp").unwrap();
    let client = async |path: &Path| Client::connect(path).await.unwrap();
    let receiver = running(&server, b.path()).await;
    let ticket = client(b.path()).await.invite().await.unwrap();
    let alice = Network::join(&ticket)
        .unwrap()
        .network
        .initialise(a.path())
        .unwrap()
        .peer;
    let bob = Membership::load(b.path()).unwrap().0.peer;
    fs::write(
        a.path().join("contribution.json"),
        r#"{"roles":["compute:sql","storage:index"]}"#,
    )
    .unwrap();
    let args = CrawlArgs {
        pattern: pattern_for(&server, "size.test/terms"),
        from: Some(pattern_for(&server, "size.test/terms")),
        limit: Some(1),
    };
    let fetcher = running(&server, a.path()).await;
    let connected = async || {
        wait::until("B’s contribution", || async {
            let status = client(a.path()).await.status().await.unwrap();
            status.neighbours.get(&bob.to_string())?.clone()
        })
        .await
    };
    connected().await;
    let report = client(a.path())
        .await
        .crawl(args.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(report.captured, 1);
    assert_eq!(server.log().await.len(), 1);
    for peer in [a.path(), b.path()] {
        let headings = wait::until("published heading", || async {
            let mut rows = Vec::new();
            let sql = "SELECT c.peer, d.text FROM captures c JOIN dom d USING (capture_id) WHERE d.name = 'h2'";
            if let Err(e) = client(peer).await.sql(sql.into(), |batch| rows.extend(batch.rows)).await {
                assert!(e.to_string().contains("incomplete") || e.to_string().contains("stale"),"{e}");
                return None;
            }
            (!rows.is_empty()).then_some(rows)
        }).await;
        assert_eq!(
            headings,
            [vec![
                Value::Text(alice.to_string()),
                Value::Text("Cancellation".into())
            ]]
        );
    }
    assert_eq!(
        client(b.path())
            .await
            .status()
            .await
            .unwrap()
            .archives
            .unwrap()
            .open,
        1
    );
    assert!(!a.path().join("archive").exists());
    stop(a.path(), fetcher).await;
    stop(b.path(), receiver).await;
    let local = Store::open(a.path()).unwrap();
    let input = local
        .captures(&Part::whole_site("size.test"))
        .unwrap()
        .pop()
        .unwrap();
    assert!(!input.archived);
    drop(local);
    let original = Store::open(b.path()).unwrap();
    let saved = original
        .captures(&original.parts()[0])
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(input.capture_id, saved.capture_id);
    assert_eq!(input.signature, saved.signature);
    assert_eq!(input.record, saved.record);
    assert_eq!(saved.record.crawl, report.crawl);
    assert_eq!(*saved.record.peer, *alice.as_bytes());
    assert_eq!(
        saved.document.as_deref(),
        Some(b"<h2>Cancellation</h2>".as_slice())
    );
    println!(
        "{} signed payload bytes ({} metadata, 64 signature, 40 gzip)",
        saved.record.encode().len() + 104,
        saved.record.encode().len()
    );
    drop(original);
    let mut interrupted = CrawlFile::all(a.path()).unwrap().pop().unwrap();
    interrupted.state = State::Unconfirmed {
        peer: iroh_tickets::endpoint::EndpointTicket::new(bob.into()),
        id: input.capture_id,
    };
    fs::remove_file(a.path().join(owc_crawl::index::DATABASE)).unwrap();
    interrupted.write(a.path()).unwrap();
    let fetcher = running(&server, a.path()).await;
    let unknown = client(a.path())
        .await
        .crawl(args.clone(), |_| panic!("refetched"))
        .await
        .unwrap_err();
    assert!(
        unknown.to_string().contains("archive unconfirmed"),
        "{unknown}"
    );
    stop(a.path(), fetcher).await;
    let receiver = running(&server, b.path()).await;
    let fetcher = running(&server, a.path()).await;
    connected().await;
    let resumed = client(a.path())
        .await
        .crawl(args.clone(), |_| panic!("refetched"))
        .await
        .unwrap();
    assert_eq!(resumed.crawl, report.crawl);
    assert_eq!(resumed.captured, 1);
    assert!(resumed.carried_on);
    assert_eq!(server.log().await.len(), 1);
    let again = client(a.path()).await.crawl(args, |_| {}).await.unwrap();
    assert_ne!(again.crawl, report.crawl);
    assert_eq!(server.log().await.len(), 2);
    stop(a.path(), fetcher).await;
    stop(b.path(), receiver).await;
    assert_eq!(Store::open(b.path()).unwrap().verify().unwrap(), 2);
}

#[tokio::test]
async fn without_an_archive_contribution_the_capture_is_fetched_but_not_counted_as_saved() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let data = dir.path();
    let contribution = data.join("contribution.json");
    fs::write(&contribution, r#"{"roles":["compute:crawl"]}"#).unwrap();
    let peer = running(&server, data).await;
    let crawl = async || {
        Client::connect(data)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern: pattern_for(&server, "size.test/terms"),
                    from: None,
                    limit: Some(1),
                },
                |_| {},
            )
            .await
    };
    let error = crawl().await.unwrap_err();
    assert!(matches!(&error, ClientError::Remote(e) if e.error_code() == ErrorCode::StorageFailed));
    assert!(error.to_string().contains("archive failed"), "{error}");
    assert_eq!(server.log().await.len(), 1);
    assert!(!data.join("archive").exists());
    fs::remove_file(contribution).unwrap();
    assert_eq!(crawl().await.unwrap().captured, 1);
    stop(data, peer).await;
    assert_eq!(Store::open(data).unwrap().verify().unwrap(), 1);
    let writes: Vec<serde_json::Value> = written(data)
        .into_iter()
        .filter(|entry: &serde_json::Value| entry["what"] == "archive")
        .collect();
    assert_eq!(writes[0]["outcome"], "failed");
    assert_eq!(writes[1]["outcome"], "confirmed");
    assert_eq!(
        writes[1]["peer"],
        Store::open(data).unwrap().peer().to_string()
    );
}

fn written(folder: &Path) -> Vec<serde_json::Value> {
    let mut entries = owc_logs::recent(folder, usize::MAX).unwrap();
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
        parse_program(),
        async move {
            finished.await.unwrap();
        },
    ));
    wait::peer_answers(dir.path(), &daemon).await;
    let mut client = Client::connect(dir.path()).await.unwrap();
    let status = client.check_target().await.unwrap();
    let view = client.reports().await.unwrap();
    assert_eq!(view.connected_peer, status.peer_id);
    assert!(!view.neighbours);
    assert_eq!(view.reports.len(), 1);
    let report = &view.reports[0];
    assert_eq!(report.peer_id, status.peer_id);
    assert_eq!(report.fleet_id, status.fleet_id);
    assert_eq!(report.contribution.roles, status.contribution.roles);
    assert_eq!(report.contribution.ip_country, None);
    assert_eq!(report.usage.cpu, None);
    assert_eq!(report.usage.memory, None);
    finish.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}
