use super::*;
use futures::{StreamExt, stream};
use std::sync::atomic::Ordering;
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
async fn a_new_dispatcher_can_lend_as_soon_as_the_board_changes() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let old = Peer::new(&net, &lookup).await;
    let new = Peer::new(&net, &lookup).await;
    let new = with_board(new, &[old.id()], &net, &lookup).await?;
    let old = with_board(old, &[new.id()], &net, &lookup).await?;
    let _fetcher = old.attach()?;
    let store = new.attach()?;
    for peer in [&old, &new] {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    set_contribution(&new.service, old.id(), 1 << 30);
    let request = CrawlRequest {
        name: None,
        pattern: Pattern::parse(&format!("http://status.test:{}/", server.main))?,
        from: None,
        limit: 1,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let keep = &new.service.keep;
    assert_eq!(keep.holders("status.test")[0], old.id());
    keep.refresh(offers(&[new.id()]));
    let work = async {
        old.service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
        assert_eq!(
            new.service.register(&request, tx.clone()).await?.captured,
            1
        );
        old.service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
        new.service.note_other_version(&old.service);
        assert_eq!(new.service.register(&request, tx).await?.captured, 1);
        anyhow::Ok(())
    };
    tokio::select! {
        _ = keep.run(&new.service) => unreachable!(),
        result = timeout(Duration::from_secs(5), work) => result??,
    }
    let pages = store.with_store(|s| s.captures(&Part::whole_site("status.test")))?;
    assert_eq!(*pages[0].record.peer, *new.id().as_bytes());
    assert_eq!(*pages[1].record.peer, *old.id().as_bytes());
    Ok(())
}

#[tokio::test]
async fn a_lost_loan_is_fetched_by_the_dispatcher_and_a_late_reply_is_not_read() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let board = [dispatcher.id()];
    let fetcher = with_board(Peer::new(&net, &lookup).await, &board, &net, &lookup).await?;
    let dispatcher = with_board(dispatcher, &board, &net, &lookup).await?;
    let service = &dispatcher.service;
    let store = dispatcher.attach()?;
    let remote = fetcher.attach()?;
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
    service.enable_crawling(
        Arc::new(server.fetcher_with(owc_fetcher::Limits {
            connect: Duration::from_secs(1),
            response: Duration::from_secs(4),
            ..Default::default()
        })),
        Default::default(),
    );
    set_contribution(service, fetcher.id(), 1 << 30);
    let work = async {
        for broken in [true, false] {
            let host = if broken { "status.test" } else { "other.test" };
            let request = CrawlRequest {
                name: None,
                pattern: Pattern::parse(&server.pattern(host))?,
                from: None,
                limit: 1,
            };
            let gate = fetcher.service.reply_gate.lock().await;
            let (tx, _rx) = tokio::sync::mpsc::channel(2);
            let run = service.register(&request, tx);
            tokio::pin!(run);
            tokio::select! {
                result = &mut run => panic!("loan did not reach fetcher: {result:?}"),
                _ = fetcher.service.reached_gate.notified() => (),
            }
            let held = service.frontier_stream(fetcher.id().into()).await?;
            if broken {
                held.0.close(1u8.into(), b"lost loan");
            }
            let report = timeout(Duration::from_secs(20), run).await??;
            assert_eq!(report.captured, 1);
            let times = arrivals(&server, host).await;
            assert_eq!(times.len(), 2);
            assert!(times[1] - times[0] >= 1_000_000);
            drop(timeout(Duration::from_secs(5), fetcher.service.fetching.lock()).await?);
            drop(held);
            let mut places = Vec::new();
            for _ in 0..routes::FANOUT {
                let place = service
                    .requests
                    .place(fetcher.id(), protocol::Place::Borrow);
                places.push(timeout(Duration::from_secs(1), place).await?);
            }
            drop(places);
            drop(gate);
            let pages = store.with_store(|s| s.captures(&Part::whole_site(host)))?;
            assert_eq!(pages.len(), 1);
            assert_eq!(*pages[0].record.peer, *dispatcher.id().as_bytes());
            assert!(!remote.with_store(|s| s.has_site(host)));
        }
        Ok(())
    };
    tokio::select! {
        _ = service.run() => unreachable!(),
        result = timeout(Duration::from_secs(60), work) => result?,
    }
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
    let store = dispatcher.attach()?;
    let clock = store.with_store(|s| s.site_clock("status.test"))?;
    let newest = i64::MAX - 60_000_000_000;
    clock.store(newest, Ordering::Relaxed);
    dispatcher
        .service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    set_contribution(&dispatcher.service, fetcher.id(), 1 << 30);
    let (_, capture, _) = dispatcher.service.visit(job.clone()).await?;
    assert_eq!(arrivals(&server, "status.test").await.len(), 1);
    assert_eq!(*capture.record().peer, *fetcher.id().as_bytes());
    assert!(capture.record().observed_at > newest);
    assert_eq!(clock.load(Ordering::Relaxed), capture.record().observed_at);
    for (sent, earliest) in [
        (1_000_000_000i64, 1_000_000_000i64),
        (1_000_000_000, 60_000_000_000),
        (i64::MAX - 60_000_000_000, 1),
    ] {
        let started = Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job.clone()), sent);
        let (_conn, mut rx) = dispatcher
            .service
            .frontier_request(fetcher.id().into(), request)
            .await?;
        let result = Replication::loan_reply(&mut rx, fetcher.id(), earliest, started).await;
        if sent == earliest {
            let (page, signed, _) = result?.unwrap();
            let observed = signed.record().observed_at;
            assert!(
                (sent..=sent + started.elapsed().as_nanos() as i64).contains(&observed),
                "{observed}"
            );
            assert_eq!(page.capture.observed_at_millis, observed as u64 / 1_000_000);
        } else {
            assert!(result.is_err());
        }
    }
    Ok(())
}
