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
        render_hint: None,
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
        render_hint: None,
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

#[tokio::test]
async fn concurrent_loans_fill_fetcher_slots_and_overflow_to_next_ranked_fetcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;

    let dispatcher = Peer::new(&net, &lookup).await;
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let ids = [dispatcher.id(), first.id(), second.id()];

    let dispatcher = with_board(dispatcher, &ids, &net, &lookup).await?;
    let first = with_board(first, &ids, &net, &lookup).await?;
    let second = with_board(second, &ids, &net, &lookup).await?;

    let mut board = offers(&ids);
    board[0].storage = 1 << 55;
    for peer in [&dispatcher, &first, &second] {
        peer.service.keep.refresh(board.clone());
    }

    let (store, _rows) = writer(&dispatcher.service, None)?;
    let _first_store = first.attach()?;
    let _second_store = second.attach()?;

    for peer in [&dispatcher, &first, &second] {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(4000, 6 << 30))
                .is_ok()
        );
        assert_eq!(crawl::fetch_concurrency(&peer.service.capacity()?), 2);
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }

    let check = async {
        let gate = first.service.reply_gate.lock().await;
        let borrow_from_first = |path: String| {
            let dispatcher = &dispatcher.service;
            let target = first.id();
            let url = server.url(&path);
            async move {
                let job = owc_crawl::work::Job {
                    address: url.clone(),
                    linked: url,
                    crawl: String::new(),
                    follows: None,
                    attempt: 1,
                    render_hint: None,
                };
                let sent = std::time::SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap()
                    .as_nanos() as i64;
                let started = Instant::now();
                let request = protocol::FrontierRequest::Borrow(Box::new(job), sent, false);
                let (_conn, mut rx) = dispatcher.frontier_request(target.into(), request).await?;
                Replication::loan_reply(&mut rx, sent, started).await
            }
        };

        let mut loan_one = std::pin::pin!(borrow_from_first("status.test/slot-1".into()));
        let mut loan_two = std::pin::pin!(borrow_from_first("status.test/slot-2".into()));
        tokio::select! {
            _ = &mut loan_one => panic!("first loan finished before gate opened"),
            ready = timeout(Duration::from_secs(5), first.service.reached_gate.notified()) => ready?,
        }
        tokio::select! {
            _ = &mut loan_two => panic!("second loan finished before gate opened"),
            ready = timeout(Duration::from_secs(5), first.service.reached_gate.notified()) => ready?,
        }

        let third = borrow_from_first("status.test/slot-3".into()).await?;
        assert!(third.is_none());

        drop(gate);
        assert!(loan_one.await?.is_some());
        assert!(loan_two.await?.is_some());

        let remote_url = (0..)
            .map(|i| server.url(&format!("other.test/overflow-{i}")))
            .find(|u| {
                let rank = dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes());
                rank.len() >= 2 && rank[0] == first.id() && rank[1] == second.id()
            })
            .unwrap();
        let held_first = [
            first.service.fetching.try_acquire(2).unwrap(),
            first.service.fetching.try_acquire(2).unwrap(),
        ];
        let before_loans = first
            .service
            .keep
            .loans
            .load(std::sync::atomic::Ordering::Relaxed);
        let job = owc_crawl::work::Job {
            address: remote_url.clone(),
            linked: remote_url.clone(),
            crawl: String::new(),
            follows: None,
            attempt: 1,
            render_hint: None,
        };
        let (page, _) = dispatcher.service.visit(job, true).await?;
        assert_eq!(
            first
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            before_loans + 1
        );
        let captures = store.with_store(|s| s.captures(&Segment::from_key("other.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        assert_eq!(*saved.record.peer, *second.id().as_bytes());
        drop(held_first);

        let local_first_url = (0..)
            .map(|i| server.url(&format!("other.test/local-overflow-{i}")))
            .find(|u| {
                let rank = dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes());
                rank.len() >= 2 && rank[0] == dispatcher.id() && rank[1] == second.id()
            })
            .unwrap();
        let held_local = [
            dispatcher.service.fetching.try_acquire(2).unwrap(),
            dispatcher.service.fetching.try_acquire(2).unwrap(),
        ];
        let job = owc_crawl::work::Job {
            address: local_first_url.clone(),
            linked: local_first_url,
            crawl: String::new(),
            follows: None,
            attempt: 1,
            render_hint: None,
        };
        let (page, _) = dispatcher.service.visit(job, true).await?;
        let captures = store.with_store(|s| s.captures(&Segment::from_key("other.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        assert_eq!(*saved.record.peer, *second.id().as_bytes());
        drop(held_local);

        dispatcher.service.keep.refresh(offers(&[dispatcher.id()]));
        let lone_results = futures::future::try_join_all((0..4).map(|i| {
            let url = server.url(&format!("other.test/lone-{i}"));
            let job = owc_crawl::work::Job {
                address: url.clone(),
                linked: url,
                crawl: String::new(),
                follows: None,
                attempt: 1,
                render_hint: None,
            };
            dispatcher.service.visit(job, true)
        }))
        .await?;
        assert_eq!(lone_results.len(), 4);

        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = dispatcher.service.run() => unreachable!(),
        _ = first.service.run() => unreachable!(),
        _ = second.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), check) => result?,
    }
}
