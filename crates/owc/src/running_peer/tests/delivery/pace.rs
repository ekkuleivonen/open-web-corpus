use super::*;
use futures::{FutureExt, StreamExt, stream};

use tokio::time::Instant;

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
async fn frontier_paces_starts_at_initial_rate_and_ceiling() -> Result<()> {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for n in [1u32, 5, 10] {
        let keep = keep::Keep::new();
        let host = format!("{n}.test");
        let url = format!("http://{host}:{}/", server.main).parse()?;
        let sent = n + 2;
        let starts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        stream::iter(0..sent)
            .for_each_concurrent(None, |_| {
                let pace = keep.pace(&host, n.try_into().unwrap());
                let fetcher = &fetcher;
                let url = &url;
                let starts = Arc::clone(&starts);
                async move {
                    let mut place = pace.start(false).await;
                    starts.lock().unwrap().push(Instant::now());
                    place.lent(Instant::now() + fetcher.fetch_timeout());
                    let (capture, outcome) = fetcher
                        .lent(url, owc_fetcher::fetch::CaptureClock::Local)
                        .await;
                    assert!(capture.http_status.is_some());
                    place.finish([1; 32], outcome);
                }
            })
            .await;
        let mut admitted = starts.lock().unwrap().clone();
        admitted.sort();
        assert_eq!(admitted.len(), sent as usize);
        let min_gap = Duration::from_micros((1_000_000 / u64::from(n)) * 8 / 10);
        for pair in admitted.windows(2) {
            let gap = pair[1].saturating_duration_since(pair[0]);
            assert!(gap >= min_gap, "{n} req/s gap {gap:?} < {min_gap:?}");
        }
        let times = arrivals(&server, &host).await;
        assert_eq!(times.len(), sent as usize);
    }
    Ok(())
}

#[tokio::test]
async fn frontier_overloaded_delays_one_site_but_not_another() -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let responder = tokio::spawn(async move {
        let mut count = 0usize;
        while let Ok((mut stream, _)) = listener.accept().await {
            count += 1;
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let body = if count == 1 {
                "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 2\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(body.as_bytes()).await;
            if count >= 2 {
                break;
            }
        }
    });
    let server = TestServer::start().await;
    let keep = keep::Keep::new();
    let busy_fetcher = owc_fetcher::Fetcher::with(
        test_server::TestLookup::new(),
        test_server::OnlyThis(addr),
        owc_fetcher::Limits::default(),
        test_server::fast_pace(),
    );
    let other_fetcher = server.fetcher();
    let busy_url: url::Url = format!("http://busy.test:{}/", addr.port()).parse()?;
    let other_url: url::Url = format!("http://other.test:{}/landing", server.main).parse()?;

    let busy_pace = keep.pace("busy.test", 1000.try_into().unwrap());
    let first = busy_pace.start(false).await;
    let (capture, outcome) = busy_fetcher
        .lent(&busy_url, owc_fetcher::fetch::CaptureClock::Local)
        .await;
    assert_eq!(capture.http_status, Some(503));
    assert_eq!(
        outcome,
        owc_fetcher::rate::Outcome::Overloaded(Some(Duration::from_secs(2)))
    );
    first.finish([1; 32], outcome);

    let started = Instant::now();
    let second_busy = async {
        let place = busy_pace.start(false).await;
        let elapsed = started.elapsed();
        let (capture, outcome) = busy_fetcher
            .lent(&busy_url, owc_fetcher::fetch::CaptureClock::Local)
            .await;
        place.finish([1; 32], outcome);
        (capture.http_status, elapsed)
    };
    let other = async {
        let pace = keep.pace("other.test", 1000.try_into().unwrap());
        let place = pace.start(false).await;
        let elapsed = started.elapsed();
        let (capture, outcome) = other_fetcher
            .lent(&other_url, owc_fetcher::fetch::CaptureClock::Local)
            .await;
        place.finish([1; 32], outcome);
        (capture.http_status, elapsed)
    };
    let ((busy_status, busy_wait), (other_status, other_wait)) = tokio::join!(second_busy, other);
    responder.await?;
    assert_eq!(busy_status, Some(200));
    assert!(other_status.is_some());
    assert!(busy_wait >= Duration::from_millis(1800), "{busy_wait:?}");
    assert!(other_wait < Duration::from_millis(500), "{other_wait:?}");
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
    fetcher.service.enable_crawling(Arc::new(server.fetcher()));
    let url = server.url("status.test/");
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        segment: 0,
        render_hint: None,
    };
    let _store = dispatcher.attach()?;
    for (sent, earliest) in [
        (1_000_000_000i64, 1_000_000_000i64),
        (1_000_000_000, 60_000_000_000),
        (i64::MAX - 60_000_000_000, 1),
    ] {
        let started = Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job.clone()), sent, false);
        let (_conn, mut rx) = dispatcher
            .service
            .frontier_request(fetcher.id().into(), request)
            .await?;
        let result = RunningPeer::loan_reply(&mut rx, earliest, started).await;
        if sent == earliest {
            let dispatcher::LoanReply::Done(page, _) = result? else {
                panic!("expected completed loan");
            };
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
    fetcher.service.enable_crawling(Arc::new(server.fetcher()));
    let _store = dispatcher.attach()?;
    let url = server.url("status.test/");
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        segment: 0,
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
        RunningPeer::loan_reply(&mut rx, sent, started).await
    };
    assert!(matches!(borrow().await?, dispatcher::LoanReply::Refused));
    {
        let _clock = fetcher.service.clock.lock().unwrap();
        let fetch =
            fetcher
                .service
                .fetch(job.clone(), owc_fetcher::fetch::CaptureClock::Local, false);
        assert!(matches!(fetch.now_or_never(), Some(Err(_))));
    }
    fetcher.service.set_browser_check(complete);
    assert!(matches!(borrow().await?, dispatcher::LoanReply::Done(..)));
    Ok(())
}

#[tokio::test]
async fn a_busy_fetcher_keeps_its_loan_and_gets_no_note_when_a_question_times_out() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    post_to(&dispatcher, &fetcher)?;
    post_to(&fetcher, &dispatcher)?;
    let _store = fetcher.attach()?;
    assert!(
        fetcher
            .service
            .capacity
            .set(Capacity::controlled(4000, 6 << 30))
            .is_ok()
    );
    fetcher.service.enable_crawling(Arc::new(server.fetcher()));
    let url = server.url("status.test/");
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        segment: 0,
        render_hint: None,
    };
    let gate = fetcher.service.reply_gate.lock().await;
    let lent = 1_000_000_000;
    let started = Instant::now();
    let request = protocol::FrontierRequest::Borrow(Box::new(job), lent, false);
    let (conn, mut rx) = dispatcher
        .service
        .frontier_request(fetcher.id().into(), request)
        .await?;
    timeout(protocol::HANDSHAKE, fetcher.service.reached_gate.notified()).await?;
    let slots = &fetcher.service.requests.streams;
    let held = slots.acquire_many(slots.available_permits() as u32).await?;
    let before = dispatcher.service.own_peer_report().unwrap();
    let error = dispatcher
        .service
        .ask(fetcher.id().into(), Request::CanAnswer(vec![]))
        .await
        .err()
        .unwrap();
    assert!(error.is::<tokio::time::error::Elapsed>(), "{error}");
    assert!(conn.close_reason().is_none());
    assert!(dispatcher.service.own_peer_report().unwrap() == before);
    drop(held);
    drop(gate);
    assert!(matches!(
        RunningPeer::loan_reply(&mut rx, lent, started).await?,
        dispatcher::LoanReply::Done(..)
    ));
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
        peer.service.enable_crawling(Arc::new(server.fetcher()));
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
                    segment: 0,
                    render_hint: None,
                };
                let sent = std::time::SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap()
                    .as_nanos() as i64;
                let started = Instant::now();
                let request = protocol::FrontierRequest::Borrow(Box::new(job), sent, false);
                let (_conn, mut rx) = dispatcher.frontier_request(target.into(), request).await?;
                RunningPeer::loan_reply(&mut rx, sent, started).await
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
        assert!(matches!(third, dispatcher::LoanReply::Busy));

        drop(gate);
        assert!(matches!(loan_one.await?, dispatcher::LoanReply::Done(..)));
        assert!(matches!(loan_two.await?, dispatcher::LoanReply::Done(..)));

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
            segment: 0,
            render_hint: None,
        };
        let (page, _) = dispatcher
            .service
            .visit(job, true, &Default::default())
            .await?;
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
            segment: 0,
            render_hint: None,
        };
        let (page, _) = dispatcher
            .service
            .visit(job, true, &Default::default())
            .await?;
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
                segment: 0,
                render_hint: None,
            };
            let service = &dispatcher.service;
            async move { service.visit(job, true, &Default::default()).await }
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

fn page_job(address: url::Url) -> owc_crawl::work::Job {
    owc_crawl::work::Job {
        address: address.clone(),
        linked: address,
        crawl: String::new(),
        follows: None,
        segment: 0,
        render_hint: None,
    }
}

#[tokio::test]
async fn a_page_reaches_a_working_fetcher_after_many_that_fail() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    for _ in 0..18 {
        peers.push(Peer::new(&net, &lookup).await);
    }
    let ids: Vec<_> = peers.iter().map(Peer::id).collect();
    for peer in &peers {
        peer.service.keep.refresh(offers(&ids));
    }
    let (own, working) = (&peers[0], &peers[17]);
    let _own_store = writer(&own.service, None)?;
    let _working_store = working.attach()?;
    for (peer, cores) in [(own, 0), (working, 4000)] {
        let capacity = Capacity::controlled(cores, 6 << 30);
        assert!(peer.service.capacity.set(capacity).is_ok());
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }
    for peer in &peers[1..9] {
        let other = &peer.service.requests.other_version;
        other.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let keep = &own.service.keep;
    let site = (0..)
        .map(|i| format!("site-{i}.test"))
        .find(|site| keep.dispatchers(site).contains(&own.id()))
        .unwrap();
    let url = (0..)
        .map(|i| server.url(&format!("{site}/{i}")))
        .find(|url| {
            let order = keep.fetch_ranking(url.as_str().as_bytes());
            order.iter().position(|id| *id == working.id()) == Some(17)
        })
        .unwrap();
    let lending = Default::default();
    let visit = own.service.visit(page_job(url), false, &lending);
    tokio::select! {
        _ = own.service.run() => unreachable!(),
        _ = working.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), visit) => result??,
    };
    let loans = &working.service.keep.loans;
    assert_eq!(loans.load(std::sync::atomic::Ordering::Relaxed), 1);
    let rate = own.service.policy.site_requests_per_second;
    assert_eq!(keep.pace(&site, rate).charged_total(), 9);
    Ok(())
}

#[tokio::test]
async fn each_pass_asks_a_failed_fetcher_again_and_the_wait_between_passes_grows() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let own = Peer::new(&net, &lookup).await;
    let busy = Peer::new(&net, &lookup).await;
    let failing = Peer::new(&net, &lookup).await;
    let board = offers(&[own.id(), busy.id(), failing.id()]);
    let _own_store = writer(&own.service, None)?;
    let _busy_store = busy.attach()?;
    let limits = owc_fetcher::Limits {
        connect: Duration::from_millis(150),
        response: Duration::from_millis(200),
        ..Default::default()
    };
    for (peer, cores) in [(&own, 0), (&busy, 4000), (&failing, 4000)] {
        peer.service.keep.refresh(board.clone());
        let capacity = Capacity::controlled(cores, 6 << 30);
        assert!(peer.service.capacity.set(capacity).is_ok());
        peer.service
            .enable_crawling(Arc::new(server.fetcher_with(limits)));
    }
    let loans = |peer: &Peer| {
        let loans = &peer.service.keep.loans;
        loans.load(std::sync::atomic::Ordering::Relaxed)
    };
    let _held = [
        busy.service.fetching.try_acquire(2).unwrap(),
        busy.service.fetching.try_acquire(2).unwrap(),
    ];
    let visit = async |page: &str| {
        let url = server.url(&format!("other.test/{page}"));
        own.service
            .visit(page_job(url), true, &Default::default())
            .await
    };
    let check = async {
        assert!(visit("fails").await.is_err());
        assert_eq!(loans(&failing), loans(&busy));
        assert!((3..=8).contains(&loans(&busy)), "{}", loans(&busy));
        let before = loans(&failing);
        let restart = async {
            while loans(&failing) == before {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            failing.attach()
        };
        let (page, store) = tokio::join!(visit("works-again"), restart);
        let _store = store?;
        page?;
        assert!(loans(&failing) >= before + 2);
        anyhow::Ok(())
    };
    tokio::select! {
        _ = own.service.run() => unreachable!(),
        _ = busy.service.run() => unreachable!(),
        _ = failing.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), check) => result?,
    }
}

#[tokio::test]
async fn a_page_saved_by_an_archiver_the_dispatcher_does_not_know_yet_is_not_fetched_again()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let dispatcher = Peer::new(&net, &lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    let archiver = Peer::new(&net, &lookup).await;
    for peer in [&dispatcher, &fetcher] {
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }
    let _stores = [dispatcher.attach()?, fetcher.attach()?];
    let archive = archiver.attach()?;
    let without = offers(&[dispatcher.id(), fetcher.id()]);
    let with = offers(&[archiver.id(), dispatcher.id(), fetcher.id()]);
    archiver.service.keep.refresh(with.clone());
    fetcher.service.keep.refresh(with.clone());
    dispatcher.service.keep.refresh(without);
    let site = "other.test";
    assert_eq!(fetcher.service.keep.archivers(site)[0], archiver.id());
    let url = (0..)
        .map(|i| server.url(&format!("{site}/{i}")))
        .find(|url| {
            dispatcher
                .service
                .keep
                .fetch_ranking(url.as_str().as_bytes())[0]
                == fetcher.id()
        })
        .unwrap();
    let job = owc_crawl::work::Job {
        address: url.clone(),
        linked: url,
        crawl: String::new(),
        follows: None,
        segment: 0,
        render_hint: None,
    };
    let lending = Default::default();
    let visit = dispatcher.service.visit(job, true, &lending);
    let (page, _) = tokio::select! {
        _ = archiver.service.keep.run(&archiver.service) => unreachable!(),
        page = timeout(Duration::from_secs(20), visit) => page??,
    };
    assert_eq!(server.log().await.len(), 1);
    let saved = archive.with_store(|s| s.captures(&Segment::from_key(site)))?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].capture_id, page.capture.id.unwrap());
    Ok(())
}

#[tokio::test]
async fn a_lost_loan_goes_to_the_next_fetcher_but_a_slow_page_is_waited_for() -> Result<()> {
    let net = Network::new(None).unwrap();
    let server = TestServer::start().await;
    let (own_lookup, lookup) = (MemoryLookup::new(), MemoryLookup::new());
    let own = Peer::new(&net, &own_lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    lookup.set_endpoint_info(own.service.endpoint.addr());
    post_to(&own, &fetcher)?;
    post_to(&fetcher, &own)?;
    let board = offers(&[own.id(), fetcher.id()]);
    for peer in [&own, &fetcher] {
        peer.service.keep.refresh(board.clone());
        let capacity = Capacity::controlled(4000, 6 << 30);
        assert!(peer.service.capacity.set(capacity).is_ok());
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }
    let (store, _rows) = writer(&own.service, None)?;
    let _fetcher_store = fetcher.attach()?;
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let through = EndpointAddr::new(fetcher.id()).with_ip_addr(socket.local_addr()?);
    own_lookup.set_endpoint_info(through);
    let blocked = AtomicBool::new(false);
    let forward = async {
        let client = own.service.endpoint.bound_sockets()[0];
        let target = fetcher.service.endpoint.bound_sockets()[0];
        let mut packet = vec![0; 65535];
        loop {
            let (len, from) = socket.recv_from(&mut packet).await.unwrap();
            if blocked.load(Ordering::Relaxed) {
                continue;
            }
            let to = if from == target { client } else { target };
            socket.send_to(&packet[..len], to).await.unwrap();
        }
    };
    let visit = async |name: &str| {
        let address = (0..)
            .map(|i| server.url(&format!("other.test/{name}-{i}")))
            .find(|url| own.service.keep.fetch_ranking(url.as_str().as_bytes())[0] == fetcher.id())
            .unwrap();
        let job = owc_crawl::work::Job {
            address: address.clone(),
            linked: address,
            crawl: String::new(),
            follows: None,
            segment: 0,
            render_hint: None,
        };
        let started = Instant::now();
        let (page, _) = own.service.visit(job, true, &Default::default()).await?;
        let captures = store.with_store(|s| s.captures(&Segment::from_key("other.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        anyhow::Ok((saved.record.peer, started.elapsed()))
    };
    let renewal = own.service.renewal_number(fetcher.id());
    let work = async {
        let gate = fetcher.service.reply_gate.lock().await;
        let release = async {
            tokio::time::sleep(protocol::HANDSHAKE + Duration::from_secs(1)).await;
            drop(gate);
        };
        let before = own.service.own_peer_report().unwrap();
        let (slow, ()) = tokio::join!(visit("slow"), release);
        let (peer, took) = slow?;
        assert_eq!(*peer, *fetcher.id().as_bytes());
        assert!(took > protocol::HANDSHAKE);
        assert_eq!(server.log().await.len(), 1);
        assert!(own.service.own_peer_report().unwrap() == before);
        blocked.store(true, Ordering::Relaxed);
        let (peer, took) = visit("lost").await?;
        assert_eq!(*peer, *own.id().as_bytes());
        assert!(took < protocol::HANDSHAKE * 2, "{took:?}");
        assert!(own.service.own_peer_report().unwrap() != before);
        assert_eq!(own.service.renewal_number(fetcher.id()), renewal);
        Ok(())
    };
    tokio::select! {
        _ = forward => unreachable!(),
        _ = own.service.run() => unreachable!(),
        _ = fetcher.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(50), work) => result?,
    }
}

#[tokio::test]
async fn rate_limit_on_one_fetcher_cools_down_only_that_fetcher_while_another_continues()
-> Result<()> {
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

    for (peer, cores) in [(&dispatcher, 0), (&first, 4000), (&second, 4000)] {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(cores, 6 << 30))
                .is_ok()
        );
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }

    let check = async {
        let rate_limit_url = (0..)
            .map(|i| server.url(&format!("status.test/code/429?k={i}")))
            .find(|u| dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes())[0] == first.id())
            .unwrap();
        let (page, outcome) = dispatcher
            .service
            .visit(page_job(rate_limit_url), true, &Default::default())
            .await?;
        assert_eq!(page.capture.status, Some(429));
        assert!(matches!(
            outcome,
            owc_fetcher::rate::Outcome::RateLimited(Some(_))
        ));

        let next_url = (0..)
            .map(|i| server.url(&format!("status.test/after-429-{i}")))
            .find(|u| {
                let rank = dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes());
                rank.len() >= 2 && rank[0] == first.id() && rank[1] == second.id()
            })
            .unwrap();
        let started = Instant::now();
        let (page, _) = dispatcher
            .service
            .visit(page_job(next_url), true, &Default::default())
            .await?;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "second fetcher waited for first fetcher's cooldown: {:?}",
            started.elapsed()
        );
        let captures = store.with_store(|s| s.captures(&Segment::from_key("status.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        assert_eq!(*saved.record.peer, *second.id().as_bytes());
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = dispatcher.service.run() => unreachable!(),
        _ = first.service.run() => unreachable!(),
        _ = second.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), check) => result?,
    }
}

#[tokio::test]
async fn solo_peer_waits_out_429_cooldown_instead_of_failing_with_waiting_fetcher() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let own = Peer::new(&net, &lookup).await;
    let board = [own.id()];
    let own = with_board(own, &board, &net, &lookup).await?;
    let _store = writer(&own.service, None)?;
    assert!(
        own.service
            .capacity
            .set(Capacity::controlled(4000, 6 << 30))
            .is_ok()
    );
    own.service.enable_crawling(Arc::new(server.fetcher()));

    let check = async {
        let (first, outcome) = own
            .service
            .visit(
                page_job(server.url("status.test/code/429")),
                true,
                &Default::default(),
            )
            .await?;
        assert_eq!(first.capture.status, Some(429));
        assert!(matches!(
            outcome,
            owc_fetcher::rate::Outcome::RateLimited(Some(_))
        ));

        let (second, _) = own
            .service
            .visit(
                page_job(server.url("status.test/")),
                true,
                &Default::default(),
            )
            .await?;
        assert_eq!(second.capture.status, Some(200));
        let times = arrivals(&server, "status.test").await;
        assert_eq!(times.len(), 2);
        assert!(
            times[1] - times[0] >= 1_900_000,
            "solo peer did not honour Retry-After cooldown: {times:?}"
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = own.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), check) => result?,
    }
}
