mod common;

use std::time::Duration;

use common::{OnlyThis, TestLookup, TestServer};
use owc_fetcher::{Capture, Fetcher, Limits, Pace};

fn fetcher(server: &TestServer, interval: Duration) -> Fetcher<TestLookup, OnlyThis> {
    let pace = Pace {
        interval,
        longest_wait: Duration::from_secs(5),
    };
    Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        pace,
    )
}

async fn crawl(server: &TestServer, host: &str, pages: usize, interval: Duration) -> Vec<Capture> {
    let fetcher = fetcher(server, interval);
    let mut captures = Vec::new();
    for page in 1..=pages {
        captures.push(
            fetcher
                .fetch(&server.url(host, &format!("/p/{page}")))
                .await,
        );
    }
    captures
}

fn gap(earlier: &Capture, later: &Capture) -> Duration {
    later
        .observed_at
        .duration_since(earlier.observed_at)
        .unwrap_or_default()
}

fn requests_in_any_second(captures: &[Capture]) -> usize {
    captures
        .iter()
        .map(|start| {
            let end = start.observed_at + Duration::from_secs(1);
            captures
                .iter()
                .filter(|capture| {
                    capture.observed_at >= start.observed_at && capture.observed_at < end
                })
                .count()
        })
        .max()
        .unwrap_or_default()
}

fn statuses(captures: &[Capture]) -> Vec<u16> {
    captures
        .iter()
        .map(|capture| capture.http_status.unwrap())
        .collect()
}

#[tokio::test]
async fn the_fetcher_never_goes_faster_than_its_ceiling() {
    let server = TestServer::start().await;
    let captures = crawl(&server, "strict.rate.test", 12, Duration::from_millis(250)).await;
    assert!(captures.iter().all(|capture| capture.is_complete()));
    for pair in captures.windows(2) {
        assert!(gap(&pair[0], &pair[1]) >= Duration::from_millis(250));
    }
    assert!(requests_in_any_second(&captures) <= 4);
}

#[tokio::test]
async fn too_many_requests_makes_the_fetcher_wait_as_long_as_it_is_told() {
    let server = TestServer::start().await;
    let captures = crawl(&server, "strict.rate.test", 40, Duration::from_millis(20)).await;
    let refused: Vec<usize> = captures
        .iter()
        .enumerate()
        .filter(|(_, capture)| capture.http_status == Some(429))
        .map(|(index, _)| index)
        .collect();
    assert!(!refused.is_empty(), "{:?}", statuses(&captures));
    let refused_count = refused.len();
    for index in refused {
        if let Some(next) = captures.get(index + 1) {
            assert!(gap(&captures[index], next) >= Duration::from_secs(1));
        }
    }
    assert!(
        refused_count <= captures.len() / 5,
        "{:?}",
        statuses(&captures)
    );
}

#[tokio::test]
async fn a_jump_in_response_time_makes_the_fetcher_wait_longer() {
    let server = TestServer::start().await;
    let interval = Duration::from_millis(100);
    let fetcher = fetcher(&server, interval);
    let delay = |ms: u64| server.url("slow.test", &format!("/delay?ms={ms}"));
    let mut steady = Vec::new();
    for _ in 0..6 {
        steady.push(fetcher.fetch(&delay(20)).await);
    }
    let slow = fetcher.fetch(&delay(700)).await;
    let after_slow = fetcher.fetch(&delay(20)).await;
    let after_steady = gap(&steady[4], &steady[5]);
    let waited = gap(&slow, &after_slow) - Duration::from_millis(700);
    assert!(
        after_steady < Duration::from_millis(180),
        "{after_steady:?}"
    );
    assert!(waited >= interval * 2, "{waited:?}");
}

#[tokio::test]
async fn a_site_that_slows_under_load_is_never_pushed_far() {
    let server = TestServer::start().await;
    crawl(&server, "load.rate.test", 80, Duration::from_millis(5)).await;
    let slowest = server
        .log()
        .await
        .iter()
        .map(|line| line["duration_ms"].as_f64().unwrap())
        .fold(0.0, f64::max);
    assert!(slowest < 500.0, "{slowest}");
}
