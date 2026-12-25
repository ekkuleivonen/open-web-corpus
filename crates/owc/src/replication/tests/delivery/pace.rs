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
async fn frontier_limits_bunched_arrivals_in_every_sliding_second() -> Result<()> {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for n in [1u32, 10, 100] {
        let keep = keep::Keep::new();
        let host = format!("{n}.test");
        let url = format!("http://{host}:{}/", server.main).parse()?;
        let sent = n + 2;
        let delayed = n / 4;
        let release_at = (n / 2).max(1) as usize;
        let acquired = std::sync::atomic::AtomicUsize::new(0);
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        stream::iter(0..sent)
            .for_each_concurrent(None, |i| {
                let pace = keep.pace(&host, n.try_into().unwrap());
                let fetcher = &fetcher;
                let url = &url;
                let acquired = &acquired;
                let release_tx = &release_tx;
                let mut release_rx = release_rx.clone();
                async move {
                    let mut place = pace.start().await;
                    place.lent(Instant::now() + fetcher.fetch_timeout());
                    if acquired.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 >= release_at
                    {
                        let _ = release_tx.send(true);
                    }
                    if i < delayed {
                        let _ = release_rx.wait_for(|&go| go).await;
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
    fetcher.service.enable_crawling(Arc::new(server.fetcher()));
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
        let started = Instant::now();
        let request = protocol::FrontierRequest::Borrow(Box::new(job.clone()), sent, false);
        let (_conn, mut rx) = dispatcher
            .service
            .frontier_request(fetcher.id().into(), request)
            .await?;
        let result = Replication::loan_reply(&mut rx, earliest, started).await;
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
        attempt: 1,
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
        Replication::loan_reply(&mut rx, lent, started).await?,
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
            attempt: 1,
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
            attempt: 1,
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
                attempt: 1,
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

#[tokio::test]
async fn failed_peer_is_not_retried_during_busy_passes_and_busy_wait_is_bounded() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;

    let dispatcher = Peer::new(&net, &lookup).await;
    let busy_peer = Peer::new(&net, &lookup).await;
    let failing_peer = Peer::new(&net, &lookup).await;
    let ids = [dispatcher.id(), busy_peer.id(), failing_peer.id()];

    let dispatcher = with_board(dispatcher, &ids, &net, &lookup).await?;
    let busy_peer = with_board(busy_peer, &ids, &net, &lookup).await?;
    let failing_peer = with_board(failing_peer, &ids, &net, &lookup).await?;

    let mut board = offers(&ids);
    board[0].storage = 1 << 55;
    for peer in [&dispatcher, &busy_peer, &failing_peer] {
        peer.service.keep.refresh(board.clone());
    }

    let (store, _rows) = writer(&dispatcher.service, None)?;
    let _busy_store = busy_peer.attach()?;

    let short_limits = owc_fetcher::Limits {
        connect: Duration::from_millis(150),
        response: Duration::from_millis(200),
        ..Default::default()
    };
    assert!(
        dispatcher
            .service
            .capacity
            .set(Capacity::controlled(0, 0))
            .is_ok()
    );
    dispatcher
        .service
        .enable_crawling(Arc::new(server.fetcher_with(short_limits)));
    for peer in [&busy_peer, &failing_peer] {
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(4000, 6 << 30))
                .is_ok()
        );
        peer.service.enable_crawling(Arc::new(server.fetcher()));
    }

    let check = async {
        let url = (0..)
            .map(|i| server.url(&format!("other.test/retry-bound-{i}")))
            .find(|u| {
                let rank = dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes());
                rank.len() >= 2 && rank[0] == busy_peer.id() && rank[1] == failing_peer.id()
            })
            .unwrap();
        let make_job = |target: url::Url| owc_crawl::work::Job {
            address: target.clone(),
            linked: target,
            crawl: String::new(),
            follows: None,
            attempt: 1,
            render_hint: None,
        };

        let held = [
            busy_peer.service.fetching.try_acquire(2).unwrap(),
            busy_peer.service.fetching.try_acquire(2).unwrap(),
        ];
        let visit_task = tokio::spawn({
            let service = Arc::clone(&dispatcher.service);
            let job = make_job(url.clone());
            async move { service.visit(job, true, &Default::default()).await }
        });

        timeout(Duration::from_secs(5), async {
            while busy_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed)
                < 2
                || failing_peer
                    .service
                    .keep
                    .loans
                    .load(std::sync::atomic::Ordering::Relaxed)
                    < 1
            {
                assert!(!visit_task.is_finished(), "visit ended before peer freed");
                tokio::task::yield_now().await;
            }
        })
        .await?;

        assert_eq!(
            failing_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        drop(held);

        let (page, _) = visit_task.await??;
        let captures = store.with_store(|s| s.captures(&Segment::from_key("other.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        assert_eq!(*saved.record.peer, *busy_peer.id().as_bytes());
        assert_eq!(
            failing_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        let _held_forever = [
            busy_peer.service.fetching.try_acquire(2).unwrap(),
            busy_peer.service.fetching.try_acquire(2).unwrap(),
        ];
        let busy_before = busy_peer
            .service
            .keep
            .loans
            .load(std::sync::atomic::Ordering::Relaxed);
        let failing_before = failing_peer
            .service
            .keep
            .loans
            .load(std::sync::atomic::Ordering::Relaxed);
        let started = Instant::now();
        let outcome = dispatcher
            .service
            .visit(make_job(url), true, &Default::default())
            .await;
        assert!(outcome.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            busy_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed)
                >= busy_before + 2
        );
        assert_eq!(
            failing_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            failing_before + 1
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = dispatcher.service.run() => unreachable!(),
        _ = busy_peer.service.run() => unreachable!(),
        _ = failing_peer.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(20), check) => result?,
    }
}

#[tokio::test]
async fn refused_peer_is_not_polled_repeatedly_while_another_peer_is_busy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;

    let dispatcher = Peer::new(&net, &lookup).await;
    let busy_peer = Peer::new(&net, &lookup).await;
    let refusing_peer = Peer::new(&net, &lookup).await;
    let ids = [dispatcher.id(), busy_peer.id(), refusing_peer.id()];

    let dispatcher = with_board(dispatcher, &ids, &net, &lookup).await?;
    let busy_peer = with_board(busy_peer, &ids, &net, &lookup).await?;
    let refusing_peer = with_board(refusing_peer, &ids, &net, &lookup).await?;

    let mut board = offers(&ids);
    board[0].storage = 1 << 55;
    for peer in [&dispatcher, &busy_peer, &refusing_peer] {
        peer.service.keep.refresh(board.clone());
    }

    let (store, _rows) = writer(&dispatcher.service, None)?;
    let _busy_store = busy_peer.attach()?;
    let _refusing_store = refusing_peer.attach()?;

    assert!(
        dispatcher
            .service
            .capacity
            .set(Capacity::controlled(0, 0))
            .is_ok()
    );
    dispatcher
        .service
        .enable_crawling(Arc::new(server.fetcher()));
    assert!(
        busy_peer
            .service
            .capacity
            .set(Capacity::controlled(4000, 6 << 30))
            .is_ok()
    );
    busy_peer
        .service
        .enable_crawling(Arc::new(server.fetcher()));
    assert!(
        refusing_peer
            .service
            .capacity
            .set(Capacity::controlled(0, 0))
            .is_ok()
    );
    refusing_peer
        .service
        .enable_crawling(Arc::new(server.fetcher()));

    let check = async {
        let url = (0..)
            .map(|i| server.url(&format!("other.test/refusal-skip-{i}")))
            .find(|u| {
                let rank = dispatcher.service.keep.fetch_ranking(u.as_str().as_bytes());
                rank.len() >= 2 && rank[0] == busy_peer.id() && rank[1] == refusing_peer.id()
            })
            .unwrap();
        let job = owc_crawl::work::Job {
            address: url.clone(),
            linked: url,
            crawl: String::new(),
            follows: None,
            attempt: 1,
            render_hint: None,
        };

        let held = [
            busy_peer.service.fetching.try_acquire(2).unwrap(),
            busy_peer.service.fetching.try_acquire(2).unwrap(),
        ];
        let visit_task = tokio::spawn({
            let service = Arc::clone(&dispatcher.service);
            let job = job.clone();
            async move { service.visit(job, true, &Default::default()).await }
        });

        timeout(Duration::from_secs(5), async {
            while busy_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed)
                < 3
            {
                assert!(!visit_task.is_finished(), "visit ended before peer freed");
                tokio::task::yield_now().await;
            }
        })
        .await?;

        assert_eq!(
            refusing_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        drop(held);

        let (page, _) = visit_task.await??;
        let captures = store.with_store(|s| s.captures(&Segment::from_key("other.test")))?;
        let saved = captures
            .iter()
            .find(|c| c.capture_id == page.capture.id.unwrap())
            .unwrap();
        assert_eq!(*saved.record.peer, *busy_peer.id().as_bytes());
        assert_eq!(
            refusing_peer
                .service
                .keep
                .loans
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = dispatcher.service.run() => unreachable!(),
        _ = busy_peer.service.run() => unreachable!(),
        _ = refusing_peer.service.run() => unreachable!(),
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
        attempt: 1,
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
            attempt: 1,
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
