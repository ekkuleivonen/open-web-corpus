use super::*;
use futures::{StreamExt, stream};

use tokio::time::{Instant, sleep};

async fn arrivals(server: &TestServer, host: &str) -> Vec<i64> {
    let mut times: Vec<_> = server
        .log()
        .await
        .into_iter()
        .filter(|r| r["host"].as_str().unwrap().split(':').next() == Some(host))
        .map(|r| {
            chrono::DateTime::parse_from_rfc3339(r["time"].as_str().unwrap())
                .unwrap()
                .timestamp_micros()
        })
        .collect();
    times.sort();
    times
}

#[tokio::test]
async fn frontier_limits_bunched_arrivals_in_every_sliding_second() -> Result<()> {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for n in [1u32, 10, 100] {
        let keep = keep::Keep::new();
        let host = format!("{n}.test");
        let url = format!("http://{host}:{}/", server.main).parse()?;
        let sent = n + 2;
        stream::iter(0..sent)
            .for_each_concurrent(None, |i| {
                let pace = keep.pace(&host, n.try_into().unwrap());
                let fetcher = &fetcher;
                let url = &url;
                async move {
                    let mut place = pace.start().await;
                    place.lent(Instant::now() + fetcher.fetch_timeout());
                    if i < (n / 4).max(1) {
                        sleep(Duration::from_millis(400)).await;
                    }
                    let (capture, outcome) = fetcher
                        .lent(url, owc_fetcher::fetch::CaptureClock::Local)
                        .await;
                    assert!(capture.http_status.is_some());
                    place.finish(outcome);
                }
            })
            .await;
        let times = arrivals(&server, &host).await;
        assert_eq!(times.len(), sent as usize);
        for (a, b) in times.iter().zip(times.iter().skip(n as usize)) {
            assert!(b - a >= 1_000_000, "{n} requests/s: {times:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn frontier_retry_after_delays_one_site_but_not_another() -> Result<()> {
    let keep = keep::Keep::new();
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    let request = |host: &'static str, path: &'static str| {
        let pace = keep.pace(host, 100.try_into().unwrap());
        let url = format!("http://{host}:{}{path}", server.main)
            .parse()
            .unwrap();
        let fetcher = &fetcher;
        async move {
            let place = pace.start().await;
            let (capture, outcome) = fetcher
                .lent(&url, owc_fetcher::fetch::CaptureClock::Local)
                .await;
            place.finish(outcome);
            capture.http_status
        }
    };
    assert_eq!(request("status.test", "/code/429").await, Some(429));
    let (a, b) = tokio::join!(
        request("status.test", "/"),
        request("other.test", "/landing")
    );
    assert!(a.is_some() && b.is_some());
    let times = arrivals(&server, "status.test").await;
    assert!(times[1] - times[0] >= 2_000_000);
    assert!(arrivals(&server, "other.test").await[0] < times[1]);
    Ok(())
}

#[tokio::test]
async fn the_dispatcher_dates_loans_and_rejects_dates_outside_them() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let board = [dispatcher.id()];
    let fetcher = with_board(Peer::new(&net, &lookup).await, &board, &net, &lookup).await?;
    let dispatcher = with_board(dispatcher, &board, &net, &lookup).await?;
    let _remote = fetcher.attach()?;
    assert!(
        fetcher
            .service
            .capacity
            .set(Capacity::controlled(8000, 4 << 30))
            .is_ok()
    );
    fetcher
        .service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let url = server.url("status.test/");
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        attempt: 1,
    };
    let _store = dispatcher.attach()?;
    for (sent, earliest) in [
        (1_000_000_000i64, 1_000_000_000i64),
        (1_000_000_000, 60_000_000_000),
        (i64::MAX - 60_000_000_000, 1),
    ] {
        sleep(Duration::from_millis(1100)).await;
        let started = Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job.clone()), sent, false);
        let (_conn, mut rx) = dispatcher
            .service
            .frontier_request(fetcher.id().into(), request)
            .await?;
        let result = Replication::loan_reply(&mut rx, earliest, started).await;
        if sent == earliest {
            let (page, _) = result?.unwrap();
            assert!(page.capture.id.is_none());
            assert!(page.capture.observed_at_millis >= sent as u64 / 1_000_000);
        } else {
            assert!(result.is_err());
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_fetcher_that_has_not_rendered_a_page_declines_a_loan() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let board = [dispatcher.id()];
    let fetcher = with_board(Peer::new(&net, &lookup).await, &board, &net, &lookup).await?;
    let dispatcher = with_board(dispatcher, &board, &net, &lookup).await?;
    let _remote = fetcher.attach()?;
    assert!(
        fetcher
            .service
            .capacity
            .set(Capacity::controlled(8000, 4 << 30))
            .is_ok()
    );
    fetcher
        .service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let _store = dispatcher.attach()?;
    let url = server.url("status.test/");
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        attempt: 1,
    };
    let complete = fetcher.service.browser_check();
    fetcher
        .service
        .set_browser_check(owc_control::BrowserCheck {
            page: None,
            problem: Some("no check page rendered".into()),
            ..complete.clone()
        });
    let borrow = async || {
        let sent = std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap()
            .as_nanos() as i64;
        let started = Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job.clone()), sent, false);
        let (_conn, mut rx) = dispatcher
            .service
            .frontier_request(fetcher.id().into(), request)
            .await?;
        Replication::loan_reply(&mut rx, sent, started).await
    };
    assert!(borrow().await?.is_none());
    fetcher.service.set_browser_check(complete);
    assert!(borrow().await?.is_some());
    Ok(())
}
