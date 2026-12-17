#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::fs;
use std::path::Path;
use std::time::Duration;

use owc::daemon::serve;
use owc::network::{Network, Protection};
use owc_control::{
    Client, ClientError, CrawlArgs, ErrorCode, PROTOCOL_VERSION, QueryStatus, Request, Response,
    Value, prepare_run_dir, read_frame, socket_path, write_frame,
};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::{ParseLimits, ParseProgram};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::net::UnixStream;
use tokio::sync::oneshot;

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

#[tokio::test]
async fn one_request_crawls_every_pattern_at_once_and_answers_sql() {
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

    let mut rows = Vec::new();
    let status = Client::connect(dir.path())
        .await
        .unwrap()
        .sql(
            "SELECT site, COUNT(*) AS n FROM captures GROUP BY site ORDER BY site".to_owned(),
            |part| rows.extend(part.rows),
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![Value::Text("big.test".into()), Value::Integer(5)],
            vec![Value::Text("small.co.uk".into()), Value::Integer(5)],
        ]
    );
    match status {
        QueryStatus::Packs { footer, incomplete } => {
            assert!(!incomplete);
            assert!(footer.contains("10 of 10 captures"), "{footer}");
        }
        other => panic!("unexpected query status: {other:?}"),
    }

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

    let mut stream = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    let request = Request::crawl(CrawlArgs {
        pattern: pattern_for(&server, "*.small.co.uk/*"),
        from: None,
        limit: Some(4),
    });
    write_frame(&mut stream, &request).await.unwrap();
    let first: Response = read_frame(&mut stream).await.unwrap().unwrap();
    assert_eq!(first.kind, owc_control::RESPONSE_CAPTURE);
    drop(stream);

    wait::until("the disconnected crawl to finish", || async {
        let status = Client::connect(dir.path())
            .await
            .unwrap()
            .status()
            .await
            .unwrap();
        (status.active_crawls == 0).then_some(())
    })
    .await;

    let mut count = None;
    Client::connect(dir.path())
        .await
        .unwrap()
        .sql("SELECT COUNT(*) FROM captures".to_owned(), |part| {
            if let Some(row) = part.rows.first() {
                count = row.first().cloned();
            }
        })
        .await
        .unwrap();
    assert_eq!(count, Some(Value::Integer(4)));

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn interrupting_the_crawl_request_cancels_it_without_stopping_the_peer() {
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

    let (cancel_tx, cancel_rx) = oneshot::channel();
    let mut cancel_tx = Some(cancel_tx);
    let result = Client::connect(dir.path())
        .await
        .unwrap()
        .crawls_until(
            vec![CrawlArgs {
                pattern: pattern_for(&server, "*.small.co.uk/*"),
                from: None,
                limit: Some(50),
            }],
            |_| {
                if let Some(tx) = cancel_tx.take() {
                    let _ = tx.send(());
                }
            },
            |_| {},
            async {
                let _ = cancel_rx.await;
                Ok(())
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(ClientError::Remote(err)) if err.error_code() == ErrorCode::Cancelled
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
async fn protocol_errors_and_local_fleet_management_work_cleanly() {
    use owc_control::fleet::{Operation, Profile, Reply};

    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(10));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    let mut bad_version = Request::status();
    bad_version.version = PROTOCOL_VERSION + 1;
    let mut stream = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(&mut stream, &bad_version).await.unwrap();
    let resp: Response = read_frame(&mut stream).await.unwrap().unwrap();
    assert_eq!(
        resp.error.unwrap().error_code(),
        ErrorCode::IncompatibleVersion
    );

    let mut unknown = Request::status();
    unknown.command = 999;
    let mut stream = UnixStream::connect(socket_path(dir.path())).await.unwrap();
    write_frame(&mut stream, &unknown).await.unwrap();
    let resp: Response = read_frame(&mut stream).await.unwrap().unwrap();
    assert_eq!(resp.error.unwrap().error_code(), ErrorCode::UnknownCommand);

    let status = Client::connect(dir.path())
        .await
        .unwrap()
        .status()
        .await
        .unwrap();
    let reply = Client::connect(dir.path())
        .await
        .unwrap()
        .fleet(
            status.peer_id.clone(),
            Operation::Rename(Profile {
                name: "Desk".into(),
                icon: owc_control::fleet::Icon::Desktop,
            }),
        )
        .await
        .unwrap();
    let Reply::Details(details) = reply else {
        panic!("expected Details, got {reply:?}");
    };
    assert_eq!(details.profile.name, "Desk");

    let view = Client::connect(dir.path())
        .await
        .unwrap()
        .reports()
        .await
        .unwrap();
    assert_eq!(view.connected_peer, status.peer_id);
    assert_eq!(view.reports.len(), 1);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_peer_that_fails_to_start_says_why_in_its_logs() {
    let dir = short_dir();
    let run = prepare_run_dir(dir.path()).unwrap();
    fs::write(run.join(owc_control::SOCKET_NAME), b"not a socket").unwrap();
    let error = serve(
        dir.path().to_path_buf(),
        Fetcher::new(),
        parse_program(),
        std::future::pending(),
    )
    .await
    .unwrap_err();
    assert!(!error.is_empty());
    let recent = owc_logs::recent(dir.path(), 10).unwrap();
    assert!(recent.iter().any(|e| e.line.contains("peer_stopped")));
}

fn written(folder: &Path) -> Vec<serde_json::Value> {
    owc_logs::recent(folder, 100)
        .unwrap()
        .into_iter()
        .map(|entry| serde_json::from_str(&entry.line).unwrap())
        .collect()
}

#[tokio::test]
async fn a_peer_writes_its_logs_for_startup_crawl_and_shutdown() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server, Duration::from_millis(5));
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, parse_program(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(dir.path(), &daemon).await;

    Client::connect(dir.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: pattern_for(&server, "*.small.co.uk/*"),
                from: None,
                limit: Some(2),
            },
            |_| {},
        )
        .await
        .unwrap();

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();

    let entries = written(dir.path());
    assert!(entries.iter().any(|e| e["what"] == "peer_started"));
    assert!(entries.iter().any(|e| e["what"] == "crawl_started"));
    assert!(entries.iter().any(|e| e["what"] == "fetch"));
    assert!(entries.iter().any(|e| e["what"] == "crawl_ended"));
    assert!(entries.iter().any(|e| e["what"] == "peer_stopped"));
}
