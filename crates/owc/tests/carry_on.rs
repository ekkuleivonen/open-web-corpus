#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use libtest_mimic::{Arguments, Trial};
use owc::daemon::serve;
use owc_control::{Client, ClientError, CrawlArgs, ErrorCode};
use owc_crawl::file::{CrawlFile, State};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::process::PARSE_ARGUMENT;
use owc_parse::{ParseLimits, ParseProgram};
use owc_store::{CaptureRecord, Part, Store, build_missing_rows, rows_folder, sealed_segments};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

const PAUSE_MARKER: &str = "pause-carry-on:";

fn parse_child() {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    if let Some(at) = input
        .windows(PAUSE_MARKER.len())
        .position(|window| window == PAUSE_MARKER.as_bytes())
    {
        let rest = &input[at + PAUSE_MARKER.len()..];
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(rest.len());
        let line = String::from_utf8_lossy(&rest[..end]);
        let mut fields = line.split('|');
        let arm = fields.next().map(Path::new);
        let entered = fields.next().map(Path::new);
        let release = fields.next().map(Path::new);
        if arm.is_some_and(|path| path.exists()) {
            if let Some(entered) = entered {
                fs::write(entered, b"entered").unwrap();
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                if release.is_some_and(|path| path.exists()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_owc"))
        .arg(PARSE_ARGUMENT)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let status = child.wait().unwrap();
    std::process::exit(status.code().unwrap_or(1));
}

fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap()
}

fn pattern_for(server: &TestServer, text: &str) -> String {
    let (host, path) = text.split_once('/').unwrap_or((text, ""));
    format!("http://{host}:{}/{path}", server.main)
}

fn paced_fetcher(server: &TestServer) -> Fetcher<TestLookup, OnlyThis> {
    Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        Pace {
            interval: Duration::from_millis(10),
            longest_wait: Duration::from_secs(2),
        },
    )
}

async fn wait_ready(data: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(client) = Client::connect(data).await
            && client.status().await.is_ok()
        {
            return;
        }
        assert!(Instant::now() < deadline, "daemon never became ready");
        sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_file(path: &Path, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        sleep(Duration::from_millis(10)).await;
    }
}

fn pause_html(arm: &Path, entered: &Path, release: &Path) -> Vec<u8> {
    format!(
        "<html><body>{PAUSE_MARKER}{}|{}|{}\n</body></html>",
        arm.display(),
        entered.display(),
        release.display(),
    )
    .into_bytes()
}

fn record_html(store: &mut Store, part: &Part, url: &str, crawl: &str, body: &[u8]) {
    let mut record = CaptureRecord::new(url, 1, crawl);
    record.format = Some("html".to_owned());
    store.record(part, record, Some(body)).unwrap();
}

fn open_files_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("open-") && name.ends_with(".arrows"))
        })
        .collect()
}

async fn carrying_on_lets_another_crawl_record_captures_and_stops_within_a_second() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let signals = short_dir();
    let arm = signals.path().join("arm");
    let entered = signals.path().join("entered");
    let release = signals.path().join("release");

    let part = Part::whole_site("other.test");
    let pattern = pattern_for(&server, "other.test/*");
    {
        let mut store = Store::open(dir.path()).unwrap();
        let url = pattern_for(&server, "other.test/");
        let html = pause_html(&arm, &entered, &release);
        record_html(&mut store, &part, &url, "1p1", &html);
        store.seal(&part).unwrap();
    }
    let real_program = ParseProgram::new(env!("CARGO_BIN_EXE_owc"), ParseLimits::default());
    build_missing_rows(dir.path(), &real_program, &AtomicBool::new(false)).unwrap();
    CrawlFile {
        id: "1p1".to_owned(),
        pattern: pattern.clone(),
        from: None,
        limit: 10,
        state: State::Running,
    }
    .write(dir.path())
    .unwrap();
    fs::write(&arm, b"armed").unwrap();

    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server);
    let program = ParseProgram::new(std::env::current_exe().unwrap(), ParseLimits::default());
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, program, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(dir.path()).await;

    let first_data = dir.path().to_path_buf();
    let first = tokio::spawn(async move {
        Client::connect(&first_data)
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
    });
    wait_for_file(&entered, "carry-on parse to start").await;

    let second = timeout(
        Duration::from_secs(5),
        Client::connect(dir.path()).await.unwrap().crawl(
            CrawlArgs {
                pattern: pattern_for(&server, "*.small.co.uk/*"),
                from: None,
                limit: Some(3),
            },
            |_| {},
        ),
    )
    .await
    .expect("second crawl was held up while the first crawl carried on")
    .unwrap();
    assert_eq!(second.captured, 3);
    assert!(!first.is_finished());

    let stopping = Instant::now();
    timeout(Duration::from_secs(2), async {
        Client::connect(dir.path())
            .await
            .unwrap()
            .stop()
            .await
            .unwrap();
        daemon.await.unwrap().unwrap();
    })
    .await
    .expect("peer did not stop within two seconds while carrying on");
    let stopped_in = stopping.elapsed();
    assert!(
        stopped_in < Duration::from_secs(1),
        "peer took {stopped_in:?} to stop while carrying on"
    );

    let first_error = first.await.unwrap().unwrap_err();
    match first_error {
        ClientError::Remote(error) => assert_eq!(error.error_code(), ErrorCode::Cancelled),
        other => panic!("expected cancelled carry-on, got {other:?}"),
    }

    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store
            .captures(&Part::whole_site("small.co.uk"))
            .unwrap()
            .len(),
        3
    );
}

async fn carrying_on_keeps_its_open_file_while_another_crawl_seals_the_same_part() {
    let server = TestServer::start().await;
    let dir = short_dir();
    let signals = short_dir();
    let arm = signals.path().join("arm");
    let entered = signals.path().join("entered");
    let release = signals.path().join("release");

    let part = Part::whole_site("small.co.uk");
    let pattern = pattern_for(&server, "news.small.co.uk/item*");
    let from = pattern_for(&server, "news.small.co.uk/item-seed");
    let next_target = pattern_for(&server, "news.small.co.uk/item-1");
    {
        let mut store = Store::open(dir.path()).unwrap();
        let html = pause_html(&arm, &entered, &release);
        for index in 0..10 {
            let url = pattern_for(&server, &format!("news.small.co.uk/item-seed-{index}"));
            let body = if index == 0 {
                html.as_slice()
            } else {
                b"<html></html>"
            };
            record_html(&mut store, &part, &url, "1p1", body);
        }
        store.seal(&part).unwrap();
        let link_page = format!(r#"<html><body><a href="{next_target}">next</a></body></html>"#);
        record_html(&mut store, &part, &from, "1p1", link_page.as_bytes());
    }
    let real_program = ParseProgram::new(env!("CARGO_BIN_EXE_owc"), ParseLimits::default());
    build_missing_rows(dir.path(), &real_program, &AtomicBool::new(false)).unwrap();
    CrawlFile {
        id: "1p1".to_owned(),
        pattern: pattern.clone(),
        from: Some(from.clone()),
        limit: 12,
        state: State::Running,
    }
    .write(dir.path())
    .unwrap();

    let (_shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let data = dir.path().to_path_buf();
    let fetcher = paced_fetcher(&server);
    let program = ParseProgram::new(std::env::current_exe().unwrap(), ParseLimits::default());
    let daemon = tokio::spawn(async move {
        serve(data, fetcher, program, async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(dir.path()).await;

    fs::write(&arm, b"armed").unwrap();
    let first_data = dir.path().to_path_buf();
    let first = tokio::spawn(async move {
        Client::connect(&first_data)
            .await
            .unwrap()
            .crawl(
                CrawlArgs {
                    pattern,
                    from: Some(from),
                    limit: Some(12),
                },
                |_| {},
            )
            .await
    });
    wait_for_file(&entered, "carry-on parse to pause on segment").await;

    let second = timeout(
        Duration::from_secs(5),
        Client::connect(dir.path()).await.unwrap().crawl(
            CrawlArgs {
                pattern: pattern_for(&server, "small.co.uk/*"),
                from: None,
                limit: Some(2),
            },
            |_| {},
        ),
    )
    .await
    .expect("second crawl on the same site was held up")
    .unwrap();
    assert_eq!(second.captured, 2);

    let deadline = Instant::now() + Duration::from_secs(5);
    let part_dir = loop {
        let segments = sealed_segments(dir.path()).unwrap();
        if segments.len() >= 2 && segments.iter().all(|(_, path)| rows_folder(path).is_some()) {
            break segments[0].1.parent().unwrap().to_path_buf();
        }
        assert!(
            Instant::now() < deadline,
            "rows builder never finished building the sealed segment"
        );
        sleep(Duration::from_millis(20)).await;
    };
    sleep(Duration::from_millis(100)).await;
    assert!(
        !open_files_in(&part_dir).is_empty(),
        "open file was deleted while carry-on still needed it"
    );

    fs::write(&release, b"go").unwrap();
    let report = timeout(Duration::from_secs(5), first)
        .await
        .expect("carry-on did not finish after release")
        .unwrap()
        .unwrap();
    assert!(report.carried_on);
    assert_eq!(report.captured, 12);

    Client::connect(dir.path())
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    daemon.await.unwrap().unwrap();
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some(PARSE_ARGUMENT) {
        parse_child();
        return;
    }
    let tests = vec![
        Trial::test(
            "carrying_on_lets_another_crawl_record_captures_and_stops_within_a_second",
            || {
                let runtime = tokio::runtime::Runtime::new().unwrap();
                runtime.block_on(
                    carrying_on_lets_another_crawl_record_captures_and_stops_within_a_second(),
                );
                Ok(())
            },
        ),
        Trial::test(
            "carrying_on_keeps_its_open_file_while_another_crawl_seals_the_same_part",
            || {
                let runtime = tokio::runtime::Runtime::new().unwrap();
                runtime.block_on(
                    carrying_on_keeps_its_open_file_while_another_crawl_seals_the_same_part(),
                );
                Ok(())
            },
        ),
    ];
    libtest_mimic::run(&Arguments::from_args(), tests).exit();
}
