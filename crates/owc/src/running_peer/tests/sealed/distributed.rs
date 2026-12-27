mod parity;
pub(in crate::running_peer::tests) mod search;

use super::super::super::sql::Running;
use super::*;
use owc_control::QueryStatus;
use owc_store::Readers;

fn wikipedia(store: &CrawlStore, n: i64, count: usize) -> Result<()> {
    let body = (0..count)
        .map(|i| format!("<h2>Repeated {}</h2>", i % 20))
        .collect::<String>();
    keep(
        store,
        &format!("https://en.wikipedia.org/wiki/SQL_{}", n % 2),
        n,
        body.as_bytes(),
    )
}

fn keep(store: &CrawlStore, url: &str, n: i64, body: &[u8]) -> Result<()> {
    let mut record = CaptureRecord::new(url, n, "1p1");
    record.http_status = Some(200);
    record.format = Some("html".into());
    store.with_store(|s| {
        s.record_response(
            &Segment::from_key("wikipedia.org"),
            record,
            Some(body),
            Some(body),
        )
    })?;
    Ok(())
}

pub async fn start(peer: &Peer, sql: &str) -> Result<Running> {
    peer.service
        .sql(
            sql,
            &peer.service.readers().unwrap_or_default(),
            QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .map_err(anyhow::Error::msg)
}

pub async fn collect(mut run: Running) -> Result<(Vec<Vec<Value>>, usize)> {
    let mut rows = Vec::new();
    while let Some(batch) = run.next_rows().await.map_err(anyhow::Error::msg)? {
        rows.extend(batch);
    }
    let (sent, received) = run.bytes();
    println!(
        "{} workers, {} rows, {sent} sent, {received} received",
        run.workers().len(),
        rows.len()
    );
    run.finish(&Ok(()));
    Ok((rows, received))
}

async fn reference(peers: &[&Peer], sql: &str) -> Result<Vec<Vec<Value>>> {
    Ok(rows(local_answer(peers, sql).await?).await)
}

async fn local_answer(peers: &[&Peer], sql: &str) -> Result<Answer> {
    let mut files = vec![];
    for p in peers {
        files.extend(owc_store::snapshot(p.dir.path())?);
    }
    let limits = QueryLimits::of_this_machine().unwrap();
    owc_sql::ask_snapshot(
        files,
        sql,
        limits,
        tokio::time::Instant::now() + limits.time,
        Readers::new().enter(),
    )
    .await
    .map_err(anyhow::Error::msg)
}

fn sorted(mut rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    rows.sort_by_cached_key(|r| format!("{r:?}"));
    rows
}

async fn fails(peer: &Peer, sql: &str, expected: &str) {
    let error = match start(peer, sql).await {
        Err(e) => e.to_string(),
        Ok(mut run) => loop {
            match run.next_rows().await {
                Ok(Some(_)) => (),
                Ok(None) => panic!("accepted incomplete SQL"),
                Err(e) => {
                    run.finish(&Err(Some(e.clone())));
                    break e;
                }
            }
        },
    };
    println!("{error}");
    assert!(error.contains(expected), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asking_a_holder_counts_only_assigned_sites_and_reports_the_ready_prefix() -> Result<()> {
    use super::super::super::sql::{Job, Work};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let reader = with_board(reader, &board, &net, &lookup).await?;
    let stores = [attach(&a)?, attach(&b)?, attach(&reader)?];
    for (peer, store) in [&a, &b, &reader].into_iter().zip(&stores) {
        add_capture(store, 1)?;
        wikipedia(store, 1, 3)?;
        build(peer, store, RowsPolicy::default()).await?;
    }
    add_capture(&stores[0], 2)?;
    let job = Job {
        work: Work::Sites {
            sites: [SITE.to_string()].into(),
        },
        fragments: owc_sql::distributed::question(SQL, QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap()
            .distribute()
            .unwrap()
            .fragments,

        message_bytes: owc_sql::distributed::MAX_MESSAGE,
    };
    let (_connection, mut reply) = b
        .service
        .begin(reader.id().into(), &Session::Sql(job))
        .await?;
    assert!(matches!(
        serde_json::from_slice::<Reply>(&reply.read_to_end(protocol::MAX_METADATA).await?)?,
        Reply::Stale
    ));
    let run = start(&reader, SQL).await?;
    assert_eq!(run.workers(), [a.id()]);
    assert!(
        run.status.to_string().contains("1 awaiting indexing"),
        "{}",
        run.status
    );
    assert_eq!(collect(run).await?.0.len(), 1);
    let count = "SELECT count(*) FROM captures WHERE site IN ('example.com','wikipedia.org')";
    for peer in [&reader, &a] {
        let run = start(peer, count).await?;
        assert!(run.status.to_string().contains("1 of 1 peers answered"));
        assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    }
    let run = start(&reader, &count.replace("wikipedia.org", "missing.test")).await?;
    assert!(
        run.status
            .to_string()
            .starts_with("1 of 2 peers answered. Missing sites: missing.test.")
    );
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    fails(
        &reader,
        "SELECT count(*) FROM captures WHERE site='missing.test'",
        "0 of 1",
    )
    .await;
    let mut offers = offers(&board);
    offers.push(owc_ranking::Offer {
        holds_archive: None,
        holds_index: None,
        not_ready: Vec::new(),
        reliability_step: None,
        total_step: None,
        no_answer: false,
        data_centre: false,
        displaced: false,
        connection: None,
        slow_disk: false,
        id: reader.id().to_string(),
        fleet: reader.id().to_string(),
        storage: 0,
        cpu_millicores: 0,
        memory_bytes: 0,
        renders_pages: true,
    });
    reader.service.keep.refresh(offers);
    let sql = "SELECT count(*) FROM captures";
    let run = start(&a, sql).await?;
    assert!(run.status.to_string().starts_with("2 of 2 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    let run = start(&reader, sql).await?;
    assert!(run.status.to_string().starts_with("2 of 2 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    settings(&a, r#"{"memory_bytes":1}"#)?;
    let run = start(&reader, sql).await?;
    assert!(run.status.to_string().starts_with("1 of 2 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    settings(&b, r#"{"memory_bytes":1}"#)?;
    fails(&reader, sql, "0 of 2 peers answered").await;
    Ok(())
}

#[tokio::test]
async fn only_silence_counts_even_when_a_peer_refuses_work_or_runs_another_version() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let before = a.service.own_peer_report().unwrap();
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Busy
    ));
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::EmptySegment(String::new()))
            .await?,
        Reply::Refused
    ));
    b.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    assert!(
        a.service
            .ask(b.id().into(), Request::CanAnswer(vec![]))
            .await
            .is_err()
    );
    assert_eq!(a.service.own_peer_report().unwrap(), before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarted_neighbours_still_expect_the_peer_that_stayed_off() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let only = attach(&c)?;
    add_capture(&only, 1)?;
    build(&c, &only, RowsPolicy::default()).await?;
    assert_eq!(only.with_store(|s| s.verify())?, 1);
    post_to(&c, &a)?;
    post_to(&c, &b)?;
    c.router.shutdown().await?;
    let a = a.restart(&net, &lookup).await;
    let b = b.restart(&net, &lookup).await;
    let _a = attach(&a)?;
    let other = attach(&b)?;
    wikipedia(&other, 2, 1)?;
    build(&b, &other, RowsPolicy::default()).await?;
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    let run = start(&a, "SELECT count(*) FROM captures").await?;
    assert!(
        run.status.to_string().starts_with("1 of 2 peers answered"),
        "{}",
        run.status
    );
    assert!(!run.status.is_complete());
    let status = run.status.clone();
    let rows = collect(run).await?.0;
    assert_eq!(rows, [vec![Value::Integer(1)]]);
    let answer = owc_control::QueryAnswer {
        columns: vec!["count(*)".into()],
        rows: vec![vec![owc_control::Value::Integer(1)]],
    };
    let terminal = crate::format::answer_table(&answer, Duration::ZERO, status.clone());
    assert!(terminal.contains("1 of 2 peers answered"), "{terminal}");
    let json: serde_json::Value = serde_json::from_str(&crate::format::answer_json(
        &answer,
        Duration::ZERO,
        &status,
    ))?;
    assert_eq!(json["status"]["complete"], false);
    assert_eq!(json["status"]["expected"], 2);
    let coverage = crate::mcp::coverage_to_json(&status);
    assert_eq!(coverage["complete"], false);
    assert_eq!(coverage["expected"], 2);
    assert_eq!(coverage["answered"], 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_board_allows_metadata_but_never_reads_the_askers_captures() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&reader)?;
    add_capture(&store, 1)?;
    build(&reader, &store, RowsPolicy::default()).await?;
    for sql in [SQL, "SELECT count(*) FROM captures"] {
        fails(&reader, sql, "no holder").await;
    }
    for sql in ["SHOW TABLES", "DESCRIBE captures"] {
        let run = start(&reader, sql).await?;
        assert!(matches!(run.status, QueryStatus::Local));
        assert!(run.workers().is_empty());
        assert!(!collect(run).await?.0.is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_skips_empty_peers_and_counts_an_indexer_that_stops() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let reader = with_board(Peer::new(&net, &lookup).await, &[], &net, &lookup).await?;
    let mut peers = std::collections::BTreeMap::new();
    for _ in 0..13 {
        let peer = with_board(Peer::new(&net, &lookup).await, &[], &net, &lookup).await?;
        let store = attach(&peer)?;
        post_to(&peer, &reader)?;
        peers.insert(peer.id(), (peer, store));
    }
    let order = reader.service.keep.indexers(SITE);
    let sql = "SELECT count(*) FROM captures";
    let run = start(&reader, sql).await?;
    assert_eq!(run.workers().len(), 13);
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(0)]]);
    for id in &order[1..3] {
        let (peer, store) = &peers[id];
        add_capture(store, 1)?;
        build(peer, store, RowsPolicy::default()).await?;
    }
    let first = &peers[&order[1]].0;
    let second = &peers[&order[2]].0;
    post_to(first, &reader)?;
    for (peer, _) in peers.values() {
        for holder in [first, second] {
            if peer.id() != holder.id() {
                share_report(peer, holder)?;
            }
        }
    }
    let run = start(&reader, sql).await?;
    assert_eq!(run.workers(), [first.id()]);
    let all = "1 of 1 peers answered";
    assert!(run.status.to_string().starts_with(all), "{}", run.status);
    assert!(run.status.indexer_warning().is_none());
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    post_to(second, first)?;
    let run = start(&reader, sql).await?;
    assert!(run.status.indexer_warning().is_some());
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    share_report(second, &reader)?;
    let run = start(&reader, sql).await?;
    let all = "2 of 2 peers answered";
    assert!(run.status.to_string().starts_with(all), "{}", run.status);
    assert!(run.status.indexer_warning().is_none());
    assert_eq!(run.workers().len(), 2);
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    timeout(Duration::from_secs(30), async {
        let mut run = start(&reader, sql).await?;
        first.router.shutdown().await?;
        let error = run.next_rows().await.unwrap_err();
        let run = run
            .restart(
                &reader.service,
                sql,
                &Readers::new(),
                QueryLimits::of_this_machine().unwrap(),
                error,
            )
            .await
            .map_err(anyhow::Error::msg)?;
        assert!(run.status.to_string().starts_with("1 of 2 peers answered"));
        assert!(!run.status.is_complete());
        assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_question_rechecks_the_count_but_not_declined_indexes_after_a_disconnect()
-> Result<()> {
    let [a, b, reader] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let _stores = [a.attach()?, indexed(&b).await?, indexed(&reader).await?];
    let mut run = start(&reader, COUNT_SITE).await?;
    assert_eq!(run.workers(), [b.id()]);
    b.router.shutdown().await?;
    let before = reader.service.traffic.lock().unwrap().len();
    let error = run.next_rows().await.unwrap_err();
    let run = run
        .restart(
            &reader.service,
            COUNT_SITE,
            &Readers::new(),
            QueryLimits::of_this_machine().unwrap(),
            error,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let asked: Vec<_> = reader.service.traffic.lock().unwrap()[before..]
        .iter()
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(asked, [a.id()], "only the segment count is asked for again");
    assert!(run.status.to_string().contains(&reader.id().to_string()));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    Ok(())
}

#[tokio::test]
async fn sql_uses_the_saved_memory_instead_of_half_of_what_is_free() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let half = QueryLimits::of_this_machine().unwrap().memory;
    for (saved, expected) in [
        (64 << 20, 64 << 20..=64 << 20),
        (u64::MAX, half / 2 * 3..=usize::MAX),
    ] {
        let limits = Limits {
            memory_bytes: Some(saved),
            ..Default::default()
        };
        limits.replace(peer.dir.path())?;
        let own = peer.service.query_limits().map_err(anyhow::Error::msg)?;
        assert!(expected.contains(&own.memory), "{} of {half}", own.memory);
        let worker = peer.service.worker_limits()?.memory;
        assert!(expected.contains(&(worker * 2)), "{worker} of {half}");
    }
    Ok(())
}

async fn idle(peer: &Peer) -> Result<()> {
    let readers = peer.service.readers().unwrap();
    timeout(Duration::from_secs(10), async {
        while peer.service.sql.workers.available_permits() != 2
            || !readers.clear_of(readers.last_entered())
        {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_top_k_result_can_span_many_flight_messages() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    post_to(&writer, &writer)?;
    post_to(&writer, &charlie)?;
    let _reader = attach(&charlie)?;
    let store = attach(&writer)?;
    let mut bytes = vec![0; 512 << 10];
    blake3::Hasher::new().finalize_xof().fill(&mut bytes);
    let body: String = bytes
        .into_iter()
        .map(|b| char::from(b'a' + b % 26))
        .collect();
    for n in 0..40 {
        keep(
            &store,
            &format!("https://en.wikipedia.org/wiki/{n:02}"),
            n,
            body.as_bytes(),
        )?;
    }
    build(&writer, &store, RowsPolicy::default()).await?;
    let sql = "SELECT c.url,t.text FROM captures c JOIN documents t USING(capture_id) WHERE c.site='wikipedia.org' ORDER BY c.url LIMIT 38";
    let (found, bytes) = collect(start(&charlie, sql).await?).await?;
    assert_eq!(found.len(), 38);
    assert!(bytes > 16 << 20);
    for (i, row) in found.iter().enumerate() {
        assert_eq!(
            row[0],
            Value::Text(format!("https://en.wikipedia.org/wiki/{i:02}"))
        );
        assert!(matches!(&row[1], Value::Text(text) if text==&body));
    }
    idle(&writer).await?;
    let pair = "(SELECT text FROM documents ORDER BY capture_id LIMIT 6) UNION ALL (SELECT text FROM documents ORDER BY capture_id LIMIT 5)";
    let run = charlie
        .service
        .sql(
            pair,
            &Readers::new(),
            QueryLimits {
                memory: 16 << 20,
                ..QueryLimits::of_this_machine().unwrap()
            },
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let (rows, bytes) = collect(run).await?;
    assert_eq!(rows.len(), 11);
    assert!(
        rows.iter()
            .all(|r| matches!(&r[0], Value::Text(t) if t == &body))
    );
    assert!(bytes > 4 << 20);
    idle(&writer).await?;
    let pause = store.readers().pause();
    drop(start(&charlie, sql).await?);
    drop(pause);
    idle(&writer).await?;
    let pause = store.readers().pause();
    writer
        .service
        .sql
        .deadline_ms
        .store(1000, Ordering::Relaxed);
    fails(&charlie, sql, "worker SQL time limit").await;
    writer
        .service
        .sql
        .deadline_ms
        .store(u64::MAX, Ordering::Relaxed);
    drop(pause);
    idle(&writer).await?;
    repeated_scans_share_one_limit(&charlie, &writer).await?;
    cancelling_a_spilled_sort(&charlie, &writer).await?;
    let stats = serde_json::to_string(&charlie.service.sql_status())?;
    for private in ["SELECT", "wikipedia", &writer.id().to_string()] {
        assert!(!stats.contains(private));
    }
    settings(&writer, r#"{"memory_bytes":33554432,"disk_bytes":1}"#)?;
    fails(&charlie, sql, "worker SQL memory limit").await;
    idle(&writer).await?;
    assert!(
        writer
            .service
            .sql_status()
            .iter()
            .any(|e| e.limiting_resource.as_deref() == Some("memory"))
    );
    let limits = QueryLimits {
        memory: 4 << 20,
        scratch: 0,
        ..QueryLimits::of_this_machine().unwrap()
    };
    let mut run = charlie
        .service
        .sql(
            "SELECT repeat(url, 20000) AS wide FROM captures ORDER BY wide",
            &Readers::new(),
            limits,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let error = run.next_rows().await.unwrap_err();
    assert!(error.contains("4 MiB of memory"), "{error}");
    run.finish(&Err(Some(error)));
    drop(run);
    idle(&writer).await?;
    Ok(())
}

async fn repeated_scans_share_one_limit(charlie: &Peer, writer: &Peer) -> Result<()> {
    let both = "SELECT text FROM documents UNION ALL SELECT text FROM documents";
    for (peer, role) in [(charlie, "coordinator"), (writer, "worker")] {
        let limit = 28 << 20;
        peer.service.sql.limit.store(limit, Ordering::Relaxed);
        let mut run = start(charlie, both).await?;
        let mut partial = 0;
        let error = loop {
            match run.next_rows().await {
                Ok(Some(batch)) => partial += batch.len(),
                Ok(None) => panic!("two scans evaded the shared transfer budget"),
                Err(e) => break e,
            }
        };
        println!(
            "{role} stopped after {partial} rows, {:?} bytes: {error}",
            run.bytes()
        );
        assert!((1..80).contains(&partial));
        assert!(
            error.contains(&format!("{role} SQL transfer limit"))
                && error.contains("discard partial")
        );
        run.finish(&Err(Some(error)));
        drop(run);
        idle(writer).await?;
        peer.service.sql.limit.store(usize::MAX, Ordering::Relaxed);
        let stats = peer.service.sql_status();
        assert!(
            stats
                .iter()
                .any(|s| s.limiting_resource.as_deref() == Some("transfer")
                    && s.sent_bytes + s.received_bytes == limit as u64
                    && s.operations.as_ref().unwrap()["holder_scan"] == 2),
            "{stats:?}"
        );
    }
    Ok(())
}

async fn cancelling_a_spilled_sort(charlie: &Peer, writer: &Peer) -> Result<()> {
    let sorted = "SELECT repeat(a.url, 10) AS wide FROM captures a CROSS JOIN captures b CROSS JOIN captures c ORDER BY wide";
    for scratch in [1, 64 << 20] {
        let limits = QueryLimits {
            memory: 8 << 20,
            scratch,
            ..QueryLimits::of_this_machine().unwrap()
        };
        let mut run = charlie
            .service
            .sql(sorted, &Readers::new(), limits)
            .await
            .map_err(anyhow::Error::msg)?;
        if scratch == 1 {
            let error = run.next_rows().await.unwrap_err();
            println!("{error}");
            assert!(error.contains("temporary disk space"), "{error}");
            run.finish(&Err(Some(error)));
        } else {
            let rows = run.next_rows().await.map_err(anyhow::Error::msg)?.unwrap();
            assert!(!rows.is_empty());
            let (_, peak, spills) = run.answer.cost.measurements();
            println!("cancel after sort: peak {peak}, spilled {spills}");
            assert!(spills > 0);
        }
        drop(run);
        idle(writer).await?;
    }
    assert!(
        charlie
            .service
            .sql_status()
            .iter()
            .any(|s| s.outcome == "cancelled" && s.spilled_bytes > 0)
    );
    let recovery = "SELECT count(*) FROM documents UNION ALL SELECT count(*) FROM documents";
    assert_eq!(
        collect(start(charlie, recovery).await?).await?.0,
        [vec![Value::Integer(40)], vec![Value::Integer(40)]]
    );
    idle(writer).await?;
    Ok(())
}

const COUNT_SITE: &str = "SELECT count(*) FROM captures WHERE site='example.com'";

async fn answered_by(reader: &Peer, holder: &Peer) -> Result<()> {
    let run = start(reader, COUNT_SITE).await?;
    assert_eq!(
        run.workers(),
        if reader.id() == holder.id() {
            vec![]
        } else {
            vec![holder.id()]
        }
    );
    assert!(
        run.status.to_string().contains(&holder.id().to_string()),
        "{}",
        run.status
    );
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
    Ok(())
}

async fn holders(net: &Network, lookup: &MemoryLookup) -> [Peer; 3] {
    let mut peers = [
        Peer::new(net, lookup).await,
        Peer::new(net, lookup).await,
        Peer::new(net, lookup).await,
    ];
    let board = peers.each_ref().map(Peer::id);
    for peer in &peers {
        peer.service.keep.refresh(offers(&board));
    }
    let order = peers[0].service.keep.indexers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()).unwrap());
    peers
}

async fn indexed(peer: &Peer) -> Result<Arc<CrawlStore>> {
    let store = peer.attach()?;
    add_capture(&store, 1)?;
    build(peer, &store, RowsPolicy::default()).await?;
    Ok(store)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_indexer_uses_the_askers_readiness_even_when_all_are_copying() -> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let store = indexed(&first).await?;
    add_capture(&store, 2)?;
    build(&first, &store, RowsPolicy::default()).await?;
    let _stores = [indexed(&second).await?, indexed(&asker).await?];
    let mut board = offers(&[first.id(), second.id(), asker.id()]);
    for (n, peer) in [&first, &second, &asker].into_iter().enumerate() {
        let mut local = board.clone();
        local[n].not_ready.push(owc_ranking::Job::Index);
        peer.service.keep.refresh(local);
    }
    assert_eq!(asker.service.keep.indexers(SITE)[0], first.id());
    for (count, expected) in [(1, 1), (3, 2)] {
        for offer in &mut board[..count] {
            offer.not_ready = vec![owc_ranking::Job::Index];
        }
        asker.service.keep.refresh(board.clone());
        let run = start(&asker, "SELECT count(*) FROM captures").await?;
        assert_eq!(run.workers().len(), 2);
        assert!(run.status.is_complete(), "{}", run.status);
        assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(expected)]]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_uses_the_first_holder_even_with_fewer_free_workers() -> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let _stores = [
        indexed(&first).await?,
        indexed(&second).await?,
        indexed(&asker).await?,
    ];
    let _one = first.service.sql.workers.try_acquire()?;
    answered_by(&asker, &first).await?;
    let traffic = asker.service.traffic.lock().unwrap().clone();
    let asked_second = traffic.iter().filter(|(id, _)| *id == second.id());
    assert!(
        asked_second.count() <= 1,
        "only the segment count needs a second archiver"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_skips_a_busy_holder() -> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let _stores = [
        indexed(&first).await?,
        indexed(&second).await?,
        indexed(&asker).await?,
    ];
    let _both = first.service.sql.workers.try_acquire_many(2)?;
    answered_by(&asker, &second).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_uses_a_restarted_holder_before_it_compares() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, asker] = holders(&net, &lookup).await;
    let board = [first.id(), second.id(), asker.id()];
    let a = indexed(&first).await?;
    let _others = [indexed(&second).await?, indexed(&asker).await?];
    first.router.shutdown().await?;
    answered_by(&asker, &second).await?;
    drop(a);
    let first = with_board(first, &board, &net, &lookup).await?;
    let _store = first.attach()?;
    answered_by(&asker, &first).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_skips_a_holder_without_files() -> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let store = first.attach()?;
    wikipedia(&store, 1, 3)?;
    build(&first, &store, RowsPolicy::default()).await?;
    let _others = [indexed(&second).await?, indexed(&asker).await?];
    let run = start(
        &asker,
        "SELECT count(*) FROM captures WHERE site IN ('example.com','wikipedia.org')",
    )
    .await?;
    let status = run.status.to_string();
    assert!(
        status.contains(&format!("Holder for {SITE}: {}", second.id())),
        "{status}"
    );
    assert!(
        status.contains(&format!("Holder for wikipedia.org: {}", first.id())),
        "{status}"
    );
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    Ok(())
}

#[tokio::test]
async fn a_named_site_on_one_holder_reports_its_own_copy() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let _store = indexed(&peer).await?;
    answered_by(&peer, &peer).await
}

#[tokio::test]
async fn a_named_site_without_any_readable_holder_is_not_an_empty_answer() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let _store = peer.attach()?;
    fails(&peer, COUNT_SITE, "no holder could be read for example.com").await;
    Ok(())
}

async fn four_segments() -> Result<(Vec<Peer>, Vec<Arc<CrawlStore>>)> {
    use owc_ranking::segment_key;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers = grow::network(&net, &lookup).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    peers[0].service.raise_segment_count(SITE, 4).await?;
    for p in 0..4 {
        let key = segment_key(SITE, p);
        let url = format!("https://example.com/{p}");
        let signed = delivery::prepare_in(&stores[0], &url, 2, p);
        for store in &stores {
            store.with_store(|s| s.archive(&Segment::from_key(&key), &signed))?;
            store.with_store(|s| s.seal_site(&key))?;
        }
    }
    for i in 3..6 {
        build(&peers[i], &stores[i], RowsPolicy::default()).await?;
    }
    Ok((peers, stores))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queries_and_status_count_each_segment_once_after_index_failure() -> Result<()> {
    use owc_ranking::segment_key;
    let (peers, _stores) = four_segments().await?;
    let peer = |id| peers.iter().find(|p| p.id() == id).unwrap();
    let reader = &peers[0];
    let service = &reader.service;
    let dispatcher = peer(service.keep.dispatchers(SITE)[0]);
    let saved = dispatcher.service.new_dispatch(owc_store::SavedCrawl {
        name: "news".into(),
        pattern: "https://example.com/*".into(),
        from: "https://example.com/".into(),
        limit: 4,
        began: 1,
    });
    let mut saved = dispatcher.service.save_dispatch(&saved).await?;
    for store in &_stores {
        store.with_store(|s| -> Result<()> {
            for segment in s.segments() {
                for stored in s.captures(&segment)? {
                    let id = Some(crate::running_peer::dispatch::Kept::new(
                        stored.capture_id.into(),
                        stored.record.segment.unwrap_or(0),
                    ));
                    saved.checkpoint.visited.insert(stored.record.url, id);
                }
            }
            Ok(())
        })?;
    }
    dispatcher.service.save_dispatch(&saved).await?;
    dispatcher.service.dispatch.activity.lock().unwrap().insert(
        ("example.com".into(), "news".into()),
        crate::running_peer::dispatch::Activity::Collecting,
    );
    service
        .start_following("example.com/news", &saved.crawl)
        .await?;
    service.crawls.disconnected("example.com/news");
    let sql = "SELECT count(*), count(DISTINCT capture_id), count(DISTINCT url) FROM captures WHERE site = 'example.com'";
    let key = segment_key(SITE, 2);
    let indexes = service.keep.indexers(&key);
    let wide = "SELECT site, count(*), count(DISTINCT capture_id) FROM captures GROUP BY site";
    assert_eq!(
        collect(start(reader, wide).await?).await?.0,
        [vec![
            Value::Text(SITE.into()),
            Value::Integer(4),
            Value::Integer(4)
        ]]
    );
    for (rank, id) in indexes.iter().take(2).enumerate() {
        if rank == 1 {
            let mut interrupted = start(reader, sql).await?;
            peer(indexes[0]).router.shutdown().await?;
            let error = interrupted.next_rows().await.unwrap_err();
            let retry = interrupted
                .restart(
                    service,
                    sql,
                    &Readers::new(),
                    QueryLimits::of_this_machine().unwrap(),
                    error,
                )
                .await
                .map_err(anyhow::Error::msg)?;
            assert_eq!(collect(retry).await?.0, [vec![Value::Integer(4); 3]]);
        }
        let run = start(reader, sql).await?;
        let QueryStatus::Holders {
            holders,
            captures,
            missing,
            ..
        } = &run.status
        else {
            panic!()
        };
        assert!(missing.is_empty());
        assert_eq!(holders.len(), 4);
        assert_eq!(holders[&key], id.to_string());
        assert_eq!((captures.ready, captures.archived), (4, 4));
        assert_eq!(collect(run).await?.0, [vec![Value::Integer(4); 3]]);
        if rank == 1 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let status = timeout(Duration::from_secs(45), async {
            loop {
                let status = service.crawl_status("example.com/news").await?;
                if !status.ready_last_known {
                    return anyhow::Ok(status);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await??;
        assert_eq!((status.captures, status.ready_captures), (4, 4));
        assert!(!status.ready_last_known);
    }
    let single_sql = "SELECT url, http_status FROM captures WHERE url = 'https://example.com/2'";
    let run = start(reader, single_sql).await?;
    let QueryStatus::Holders { holders, .. } = &run.status else {
        panic!()
    };
    assert_eq!(holders.len(), 4, "{holders:?}");
    assert!(holders.contains_key(&key), "{holders:?}");
    assert_eq!(collect(run).await?.0.len(), 1);
    let pages_run = start(
        reader,
        "SELECT url, last_attempt_http_status FROM pages WHERE site = 'example.com' ORDER BY url",
    )
    .await?;
    assert_eq!(collect(pages_run).await?.0.len(), 4);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doctor_checks_the_archives_and_signed_counts_of_a_grown_site_after_a_witness_retires()
-> Result<()> {
    let (peers, _stores) = four_segments().await?;
    let reader = &peers[0];
    let service = &reader.service;
    peers[1].service.fleets.remove(peers[1].id())?;
    service
        .fleets
        .learn(&peers[1].service.fleets.removals(), false)?;
    let report = reader.doctor().await?;
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!((report.captures, report.sealed.len()), (4, 4));
    let path = reader.dir.path().join("pieces/-example.com");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    for count in [0, 8] {
        record["count"] = count.into();
        fs::write(&path, serde_json::to_vec(&record)?)?;
        assert_eq!(reader.doctor().await?.problems.len(), 1);
    }
    fs::write(&path, b"{")?;
    let problems = reader.doctor().await?.problems;
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].what, path.display().to_string());
    assert!(problems[0].detail.contains("segment count"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_grown_site_requires_archive_confirmation_before_omitting_an_unindexed_segment()
-> Result<()> {
    let peers = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    for peer in &peers {
        for other in &peers {
            peer.service
                .fleets
                .admit(other.id(), other.service.fleets.own)?;
        }
    }
    let [reader, other, last] = &peers;
    let store = indexed(reader).await?;
    let _other = other.attach()?;
    let last_store = last.attach()?;
    let mut board = offers(&peers.each_ref().map(Peer::id));
    for offer in &mut board {
        offer.holds_archive = Some(offer.id == reader.id().to_string());
        offer.holds_index = Some(offer.id == reader.id().to_string());
    }
    reader.service.keep.refresh(board);
    reader.service.raise_segment_count(SITE, 2).await?;
    let run = start(reader, COUNT_SITE).await?;
    assert!(matches!(&run.status, QueryStatus::Holders { missing, .. } if missing.is_empty()));
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    let signed = delivery::prepare_in(&store, "https://example.com/later", 2, 1);
    let key = owc_ranking::segment_key(SITE, 1);
    last_store.with_store(|s| s.archive(&Segment::from_key(&key), &signed))?;
    for stopped in [false, true] {
        if stopped {
            last.router.shutdown().await?;
        }
        let run = start(reader, COUNT_SITE).await?;
        assert!(
            matches!(&run.status, QueryStatus::Holders { missing, .. } if missing == std::slice::from_ref(&key))
        );
        assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn omnibox_queries_route_named_sites_on_two_peers_and_fail_honestly_when_holder_stops()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let equal_offers: Vec<_> = board
        .iter()
        .map(|id| owc_ranking::Offer {
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            reliability_step: None,
            total_step: None,
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
            id: id.to_string(),
            fleet: id.to_string(),
            cpu_millicores: 1000,
            memory_bytes: 2 << 30,
            renders_pages: true,
            storage: 1 << 40,
        })
        .collect();
    let a = a.restart(&net, &lookup).await;
    let b = b.restart(&net, &lookup).await;
    let reader = reader.restart(&net, &lookup).await;
    for peer in [&a, &b, &reader] {
        peer.service.keep.refresh(equal_offers.clone());
    }
    let store_a = attach(&a)?;
    let store_b = attach(&b)?;
    let _store_reader = attach(&reader)?;

    let books_site = "books.test";
    let books_holder = if a.service.keep.indexers(books_site)[0] == a.id() {
        (&a, &store_a)
    } else {
        (&b, &store_b)
    };
    let data_holder = if books_holder.0.id() == a.id() {
        (&b, &store_b)
    } else {
        (&a, &store_a)
    };
    let data_site = (0..)
        .map(|i| format!("data{i}.test"))
        .find(|site| a.service.keep.indexers(site)[0] == data_holder.0.id())
        .unwrap();

    let mut html_rec = CaptureRecord::new("https://books.test/", 1_000, "dist-q");
    html_rec.http_status = Some(200);
    html_rec.format = Some("html".into());
    let html_body =
        b"<html><head><title>Attic Books</title></head><body>A Light in the Attic</body></html>";
    books_holder.1.with_store(|s| {
        s.record_response(
            &Segment::from_key(books_site),
            html_rec,
            Some(html_body),
            Some(html_body),
        )
    })?;

    let mut json_rec = CaptureRecord::new("https://api.books.test/items.json", 2_000, "dist-q");
    json_rec.http_status = Some(200);
    json_rec.format = Some("json".into());
    let json_body = br#"{"name":"A Light in the Attic"}"#;
    books_holder.1.with_store(|s| {
        s.record_response(
            &Segment::from_key(books_site),
            json_rec,
            Some(json_body),
            Some(json_body),
        )
    })?;

    let csv_url = format!("https://{data_site}/terms.csv");
    let mut csv_rec = CaptureRecord::new(&csv_url, 3_000, "dist-q");
    csv_rec.http_status = Some(200);
    csv_rec.format = Some("csv".into());
    let csv_body = b"title,kind\nA Light in the Attic,poem\n";
    data_holder.1.with_store(|s| {
        s.record_response(
            &Segment::from_key(&data_site),
            csv_rec,
            Some(csv_body),
            Some(csv_body),
        )
    })?;

    build(&a, &store_a, RowsPolicy::default()).await?;
    build(&b, &store_b, RowsPolicy::default()).await?;
    search::build_text(&a, &store_a)?;
    search::build_text(&b, &store_b)?;

    let run_omnibox = |input: &str| {
        let reader = &reader;
        let compiled = crate::query::compile_omnibox(input, None).unwrap();
        async move {
            let workers = std::sync::Mutex::new(Vec::new());
            let reply = crate::query::answer(&compiled, |sql| {
                let workers = &workers;
                async move {
                    let run = start(reader, &sql).await.map_err(|e| e.to_string())?;
                    workers.lock().unwrap().push(run.workers());
                    let status = run.status.clone();
                    let (rows, _) = collect(run).await.map_err(|e| e.to_string())?;
                    Ok((rows, status))
                }
            })
            .await
            .map_err(anyhow::Error::msg)?;
            Ok::<_, anyhow::Error>((reply, workers.into_inner().unwrap().remove(0)))
        }
    };

    let (nav, workers) = run_omnibox("books.test").await?;
    assert_eq!(workers, vec![books_holder.0.id()]);
    assert_eq!(nav.mode, owc_control::QueryMode::Navigation);
    assert_eq!(nav.target_url.as_deref(), Some("https://books.test/"));
    assert_eq!(nav.results.len(), 1);
    assert_eq!(nav.results[0].title.as_deref(), Some("Attic Books"));

    let (missing, workers) = run_omnibox("https://books.test/missing").await?;
    assert_eq!(workers, vec![books_holder.0.id()]);
    assert_eq!(missing.mode, owc_control::QueryMode::Navigation);
    assert_eq!(
        missing.target_url.as_deref(),
        Some("https://books.test/missing")
    );
    assert!(missing.results.is_empty());

    let (filtered, workers) = run_omnibox("pattern:*.books.test/*.json attic").await?;
    assert_eq!(workers, vec![books_holder.0.id()]);
    assert_eq!(filtered.results.len(), 1);
    assert_eq!(filtered.results[0].url, "https://api.books.test/items.json");

    let (all_formats, workers) = run_omnibox(r#""light in the attic""#).await?;
    assert_eq!(workers.len(), 2);
    assert_eq!(all_formats.results.len(), 3);
    assert!(all_formats.results.iter().any(|h| h.format == "html"));
    assert!(all_formats.results.iter().any(|h| h.format == "json"));
    assert!(all_formats.results.iter().any(|h| h.format == "csv"));

    books_holder.0.router.shutdown().await?;
    lookup.remove_endpoint_info(books_holder.0.id());
    let stopped_compiled = crate::query::compile_omnibox("books.test", None).unwrap();
    fails(
        &reader,
        &stopped_compiled.sql,
        "no holder could be read for books.test",
    )
    .await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broken_store_is_reported_by_doctor_and_falls_back_in_sql() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let equal_offers: Vec<_> = [a.id(), b.id()]
        .iter()
        .map(|id| owc_ranking::Offer {
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            reliability_step: None,
            total_step: None,
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
            id: id.to_string(),
            fleet: id.to_string(),
            cpu_millicores: 1000,
            memory_bytes: 2 << 30,
            renders_pages: true,
            storage: 1 << 40,
        })
        .collect();
    let a = a.restart(&net, &lookup).await;
    let b = b.restart(&net, &lookup).await;
    let reader = reader.restart(&net, &lookup).await;
    for peer in [&a, &b, &reader] {
        peer.service.keep.refresh(equal_offers.clone());
    }
    let store_a = attach(&a)?;
    let store_b = attach(&b)?;
    let _store_reader = attach(&reader)?;

    let site = "mercari.test";
    let first_is_a = a.service.keep.indexers(site)[0] == a.id();
    let (index1, store1, index2, store2) = if first_is_a {
        (&a, &store_a, &b, &store_b)
    } else {
        (&b, &store_b, &a, &store_a)
    };
    let mut rec = CaptureRecord::new("https://mercari.test/item/1", 1_000, "dist-q");
    rec.http_status = Some(200);
    rec.format = Some("html".into());
    let body = b"<html><body>item</body></html>";
    store2
        .with_store(|s| s.record_response(&Segment::from_key(site), rec, Some(body), Some(body)))?;
    build(index2, store2, RowsPolicy::default()).await?;

    let mut other = CaptureRecord::new("https://books.test/1", 2_000, "dist-q");
    other.http_status = Some(200);
    other.format = Some("html".into());
    store1.with_store(|s| {
        s.record_response(
            &Segment::from_key("books.test"),
            other,
            Some(body),
            Some(body),
        )
    })?;
    build(index1, store1, RowsPolicy::default()).await?;
    let open = store1.with_store(|s| s.open_chunk("books.test")).unwrap();
    let day = chrono::DateTime::from_timestamp_nanos(open.id as i64).date_naive();
    let day = index1.dir.path().join("archive").join(day.to_string());
    fs::write(day, b"the shared archive folder is unavailable")?;
    assert!(store1.with_store(|s| s.seal()).is_err());
    assert!(store1.is_broken());

    let report = index1.doctor().await?;
    assert!(!report.healthy());
    assert!(
        report.problems.iter().any(|p| p.what == "local store"),
        "{:?}",
        report.problems
    );

    let named = start(
        &reader,
        "SELECT count(*) FROM captures WHERE site = 'mercari.test'",
    )
    .await?;
    assert_eq!(named.workers(), vec![index2.id()]);
    assert_eq!(collect(named).await?.0, [vec![Value::Integer(1)]]);

    let all = start(
        &reader,
        "SELECT site, count(*) FROM captures GROUP BY site ORDER BY site",
    )
    .await?;
    assert_eq!(all.workers(), vec![index2.id()]);
    assert!(matches!(
        &all.status,
        QueryStatus::Holders {
            answered: 1,
            expected: 2,
            ..
        }
    ));
    assert_eq!(
        collect(all).await?.0,
        [vec![Value::Text(site.into()), Value::Integer(1)]]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn distributed_query_through_views_narrows_sites_and_stays_private_from_other_peers()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    let c = Peer::new(&net, &lookup).await;
    b.service.fleets.admit(a.id(), a.service.fleets.own)?;

    let board = [c.id()];
    for peer in [&a, &b, &c] {
        peer.service.keep.refresh(offers(&board));
    }

    let store_c = attach(&c)?;
    for (site, url, n, format, body) in [
        (
            "shop.test",
            "https://shop.test/cheap.json",
            1,
            "json",
            r#"{"offers":{"price":"40"}}"#,
        ),
        (
            "shop.test",
            "https://shop.test/fancy.json",
            2,
            "json",
            r#"{"offers":{"price":"120"}}"#,
        ),
        (
            "other.test",
            "https://other.test/item.json",
            3,
            "json",
            r#"{"offers":{"price":"999"}}"#,
        ),
    ] {
        let mut record = CaptureRecord::new(url, n, "prices");
        record.http_status = Some(200);
        record.format = Some(format.into());
        store_c.with_store(|s| {
            s.record_response(
                &Segment::from_key(site),
                record,
                Some(body.as_bytes()),
                Some(body.as_bytes()),
            )
        })?;
    }
    build(&c, &store_c, RowsPolicy::default()).await?;

    let mut column_descriptions = BTreeMap::new();
    column_descriptions.insert("price".into(), "Price in cents".into());
    b.service
        .save_view(owc_control::SaveViewRequest {
            name: "product_prices".into(),
            sql: "SELECT p.site, p.url, CAST(j.string_value AS BIGINT) AS price FROM json j JOIN pages p USING (capture_id) WHERE j.path = '[\"offers\",\"price\"]'".into(),
            description: "Product prices from JSON offers".into(),
            column_descriptions,
            dry_run: false,
            create_only: false,
        })
        .await?;
    b.service
        .save_view(owc_control::SaveViewRequest {
            name: "expensive_products".into(),
            sql: "SELECT site, url, price FROM views.product_prices WHERE price >= 100".into(),
            description: "Expensive products".into(),
            column_descriptions: BTreeMap::new(),
            dry_run: false,
            create_only: false,
        })
        .await?;
    assert!(a.service.list_views().await?.is_empty());

    let tables_run = start(&b, "SHOW TABLES").await?;
    assert!(matches!(tables_run.status, QueryStatus::Local));
    assert!(tables_run.workers().is_empty());
    let (tables_rows, _) = collect(tables_run).await?;
    for view_name in ["product_prices", "expensive_products"] {
        assert!(
            tables_rows.iter().any(|row| {
                row.get(1) == Some(&Value::Text("views".into()))
                    && row.get(2) == Some(&Value::Text(view_name.into()))
            }),
            "{tables_rows:?}"
        );
    }

    let info_views_run = start(
        &b,
        "SELECT table_schema, table_name FROM information_schema.views WHERE table_schema = 'views' ORDER BY table_name",
    )
    .await?;
    assert!(matches!(info_views_run.status, QueryStatus::Local));
    let (info_views_rows, _) = collect(info_views_run).await?;
    assert_eq!(
        info_views_rows,
        vec![
            vec![
                Value::Text("views".into()),
                Value::Text("expensive_products".into()),
            ],
            vec![
                Value::Text("views".into()),
                Value::Text("product_prices".into()),
            ],
        ]
    );

    let desc_run = start(&b, "DESCRIBE views.product_prices").await?;
    assert!(matches!(desc_run.status, QueryStatus::Local));
    let (desc_rows, _) = collect(desc_run).await?;
    let desc_cols: Vec<_> = desc_rows
        .iter()
        .filter_map(|row| match row.first() {
            Some(Value::Text(name)) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(desc_cols, vec!["site", "url", "price"]);

    let distributed_plan = owc_sql::distributed::question_with_views(
        "SELECT url, price FROM views.expensive_products WHERE site = 'shop.test' ORDER BY price",
        owc_sql::QueryLimits::of_this_machine().unwrap(),
        &b.service.active_views(),
    )
    .await
    .map_err(anyhow::Error::msg)?
    .distribute()
    .map_err(anyhow::Error::msg)?;
    assert!(!distributed_plan.fragments.is_empty());
    for fragment in &distributed_plan.fragments {
        let bytes = String::from_utf8_lossy(fragment.plan_bytes());
        assert!(!bytes.contains("product_prices"), "{bytes}");
        assert!(!bytes.contains("expensive_products"), "{bytes}");
    }

    let prices_run = start(
        &b,
        "SELECT url, price FROM views.product_prices WHERE site = 'shop.test' ORDER BY price",
    )
    .await?;
    assert_eq!(prices_run.workers(), vec![c.id()]);
    let QueryStatus::Holders {
        answered,
        expected,
        missing,
        captures,
        holders,
        handing_over: 0,
        unconfirmed_segments: false,
        different_indexers: false,
        moving: false,
        unchecked_versions: false,
        damaged: None,
    } = &prices_run.status
    else {
        panic!("expected holders status, got {:?}", prices_run.status);
    };
    assert_eq!((*answered, *expected), (1, 1));
    assert!(missing.is_empty());
    assert_eq!((captures.ready, captures.archived), (2, 2));
    assert_eq!(
        holders.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["shop.test"]
    );
    assert_eq!(
        collect(prices_run).await?.0,
        vec![
            vec![
                Value::Text("https://shop.test/cheap.json".into()),
                Value::Integer(40),
            ],
            vec![
                Value::Text("https://shop.test/fancy.json".into()),
                Value::Integer(120),
            ],
        ]
    );

    let expensive_run = start(
        &b,
        "SELECT url, price FROM views.expensive_products WHERE site = 'shop.test' ORDER BY price",
    )
    .await?;
    assert_eq!(expensive_run.workers(), vec![c.id()]);
    let QueryStatus::Holders {
        captures, holders, ..
    } = &expensive_run.status
    else {
        panic!("expected holders status, got {:?}", expensive_run.status);
    };
    assert_eq!((captures.ready, captures.archived), (2, 2));
    assert_eq!(
        holders.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["shop.test"]
    );
    assert_eq!(
        collect(expensive_run).await?.0,
        vec![vec![
            Value::Text("https://shop.test/fancy.json".into()),
            Value::Integer(120),
        ]]
    );

    assert!(c.service.list_views().await?.is_empty());
    let c_tables_run = start(&c, "SHOW TABLES").await?;
    let (c_tables_rows, _) = collect(c_tables_run).await?;
    assert!(
        !c_tables_rows
            .iter()
            .any(|row| row.get(1) == Some(&Value::Text("views".into()))),
        "{c_tables_rows:?}"
    );
    fails(&c, "SELECT * FROM views.product_prices", "product_prices").await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_only_the_leaving_peer_has_makes_both_peers_answers_incomplete() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let leaving = attach(&a)?;
    let staying = attach(&b)?;
    let only = delivery::prepare_capture(&leaving, "https://example.com/only", 1);
    leaving.with_store(|s| s.select_storage(SITE, true))?;
    leaving.with_store(|s| s.archive_group(&[only]))?;
    leaving.with_store(|s| s.seal())?;
    assert_eq!(a.service.sites_held(), Some(1));
    let other = delivery::prepare_capture(&staying, "https://example.com/other", 2);
    staying.with_store(|s| s.select_storage(SITE, true))?;
    staying.with_store(|s| s.archive_group(&[other]))?;
    staying.with_store(|s| s.seal())?;
    build(&a, &leaving, RowsPolicy::default()).await?;
    build(&b, &staying, RowsPolicy::default()).await?;
    post_to(&b, &a)?;
    post_to(&a, &b)?;
    a.service.post_with_storage(Some(0));
    let run = start(&b, "SELECT count(*) FROM captures").await?;
    assert_eq!(run.status.handing_over(), 1);
    assert!(!run.status.is_complete());
    collect(run).await?;
    share_report(&a, &b)?;
    for peer in [&a, &b] {
        for sql in [
            "SELECT count(*) FROM captures",
            "SELECT count(*) FROM captures WHERE site='example.com'",
        ] {
            let run = start(peer, sql).await?;
            assert!(matches!(
                run.status,
                QueryStatus::Holders {
                    answered: 1,
                    expected: 1,
                    ..
                }
            ));
            assert!(!run.status.is_complete(), "{}", run.status);
            assert!(
                run.status
                    .to_string()
                    .contains("1 computer is still handing over its pages")
            );
            let json: serde_json::Value = serde_json::from_str(&crate::format::answer_json(
                &owc_control::QueryAnswer {
                    columns: vec![],
                    rows: vec![],
                },
                Duration::ZERO,
                &run.status,
            ))?;
            assert_eq!(json["status"]["complete"], false);
            assert_eq!(json["status"]["handingOver"], 1);
            assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
        }
    }
    assert_eq!(a.service.sites_held(), Some(1));
    let handed = async {
        while a.service.sites_held() != Some(0) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = a.service.run() => unreachable!(),
        _ = b.service.run() => unreachable!(),
        result = timeout(Duration::from_secs(10), handed) => result?,
    }
    assert_eq!(staying.with_store(|s| s.verify())?, 2);
    a.service.post_with_storage(Some(0));
    share_report(&a, &b)?;
    for peer in [&a, &b] {
        assert_eq!(peer.service.handing_over(), 0);
        assert_eq!(peer.service.board_peers(), 2);
    }
    let more = delivery::prepare_capture(&leaving, "https://other.test/again", 2);
    leaving.with_store(|s| s.select_storage("other.test", true))?;
    leaving.with_store(|s| s.archive_group(&[more]))?;
    a.service.post_with_storage(Some(0));
    share_report(&a, &b)?;
    assert_eq!(b.service.handing_over(), 1);
    post_to(&a, &b)?;
    assert_eq!(b.service.handing_over(), 0);
    Ok(())
}

#[tokio::test]
async fn a_clock_lock_keeps_the_index_and_a_changed_board_warns_without_losing_the_answer()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let _store = indexed(&holder).await?;
    let _empty = attach(&reader)?;
    post_to(&holder, &reader)?;
    holder.service.set_browser_check(owc_control::BrowserCheck {
        clock_problem: Some("This computer's clock has changed. Checking the time again.".into()),
        ..holder.service.browser_check()
    });
    holder.service.post_for_test();
    let sql = "SELECT count(*) FROM captures";
    let run = start(&reader, sql).await?;
    assert!(run.status.is_complete(), "{}", run.status);
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    holder.service.keep.refresh(offers(&[reader.id()]));
    let run = start(&reader, sql).await?;
    assert!(!run.status.is_complete(), "{}", run.status);
    assert_eq!(run.status.handing_over(), 0);
    assert!(run.status.indexer_warning().is_some());
    assert!(run.status.segment_warning().is_none());
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    Ok(())
}

#[tokio::test]
async fn one_silent_archiver_cannot_hide_a_later_segment_but_two_can() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = [
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
    ];
    post_to(&peers[0], &peers[1])?;
    post_to(&peers[1], &peers[0])?;
    let first = peers[0].service.keep.indexers("example.com")[0];
    peers.sort_by_key(|p| p.id() != first);
    let [a, b] = peers;
    let store = attach(&a)?;
    add_capture(&store, 1)?;
    build(&a, &store, RowsPolicy::default()).await?;
    post_to(&a, &b)?;
    post_to(&b, &a)?;
    a.service
        .no_answer(b.id(), a.service.renewal_number(b.id()));
    let sql = "SELECT count(*) FROM captures WHERE site='example.com'";
    let run = start(&a, sql).await?;
    assert!(run.status.is_complete(), "{}", run.status);
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    let c = Peer::new(&net, &lookup).await;
    post_to(&c, &a)?;
    a.service
        .no_answer(c.id(), a.service.renewal_number(c.id()));
    let run = start(&a, sql).await?;
    assert!(!run.status.is_complete(), "{}", run.status);
    assert!(run.status.to_string().contains(
        "Some computers that keep this site didn’t answer, so some pages may be missing."
    ));
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    Ok(())
}

fn damage_sealed(store: &CrawlStore) -> Result<(std::path::PathBuf, Vec<u8>)> {
    let path = store.with_store(|s| s.seal())?.unwrap();
    let mut bytes = fs::read(&path)?;
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    fs::write(&path, &bytes)?;
    Ok((path, bytes))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_damaged_original_with_finished_tables_yields_to_the_next_indexer() -> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let store = indexed(&first).await?;
    let _other = indexed(&second).await?;
    let _reader = attach(&asker)?;
    let (path, damaged) = damage_sealed(&store)?;
    let report = first.doctor().await?;
    assert!(report.sealed.iter().any(|f| !f.intact));
    assert!(store.with_store(|s| s.sealed_chunks(SITE))?.is_empty());
    answered_by(&asker, &second).await?;
    assert_eq!(fs::read(path)?, damaged);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damage_before_indexing_keeps_other_sites_in_an_incomplete_answer() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = attach(&peer)?;
    add_capture(&store, 1)?;
    let (path, damaged) = damage_sealed(&store)?;
    wikipedia(&store, 2, 1)?;
    let builder = RowsBuilder::start(peer.dir.path().into(), store.readers().clone(), |_| {});
    timeout(Duration::from_secs(10), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let all = start(&peer, "SELECT site FROM captures").await?;
    assert!(!all.status.is_complete());
    assert!(all.status.to_string().contains("damaged"), "{}", all.status);
    assert_eq!(
        collect(all).await?.0,
        [vec![Value::Text("wikipedia.org".into())]]
    );
    let healthy = start(
        &peer,
        "SELECT count(*) FROM captures WHERE site = 'wikipedia.org'",
    )
    .await?;
    assert!(healthy.status.is_complete());
    assert_eq!(collect(healthy).await?.0, [vec![Value::Integer(1)]]);
    assert_eq!(fs::read(path)?, damaged);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_retry_keeps_the_rows_of_two_unreadable_documents_and_the_rest_of_the_text()
-> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = attach(&peer)?;
    add_capture(&store, 1)?;
    build(&peer, &store, RowsPolicy::default()).await?;
    let first = damage_sealed(&store)?;
    wikipedia(&store, 2, 1)?;
    build(&peer, &store, RowsPolicy::default()).await?;
    let second = damage_sealed(&store)?;
    let mut record = CaptureRecord::new("https://healthy.test/", 3, "r1");
    record.http_status = Some(200);
    record.format = Some("html".into());
    store.with_store(|s| {
        s.record_response(
            &Segment::from_key("healthy.test"),
            record,
            Some(b"hello"),
            Some(b"hello"),
        )
    })?;
    build(&peer, &store, RowsPolicy::default()).await?;
    let sql = "SELECT count(*),count(text),max(text) FROM documents";
    let mut run = start(&peer, sql).await?;
    let error = run.next_rows().await.unwrap_err();
    let run = run
        .restart(
            &peer.service,
            sql,
            store.readers(),
            QueryLimits::of_this_machine().unwrap(),
            error,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(!run.status.is_complete());
    assert!(run.status.to_string().contains("damaged"));
    assert_eq!(
        collect(run).await?.0,
        [vec![
            Value::Integer(3),
            Value::Integer(1),
            Value::Text("hello".into())
        ]]
    );
    for (path, damaged) in [first, second] {
        assert_eq!(fs::read(path)?, damaged);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_can_use_readable_rows_when_every_copy_is_damaged() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = indexed(&peer).await?;
    let (path, bytes) = damage_sealed(&store)?;
    peer.doctor().await?;
    let run = start(&peer, SQL).await?;
    assert!(!run.status.is_complete());
    assert!(run.status.to_string().contains("damaged"));
    let rows = collect(run).await?.0;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].last(), Some(&Value::Null));
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_originals_and_short_locations_keep_the_other_sites_text() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    peer.service.keep.refresh(offers(&[peer.id()]));
    let store = indexed(&peer).await?;
    let id = store.with_store(|s| s.open_chunk(SITE)).unwrap().id;
    let warc = store.with_store(|s| s.seal())?.unwrap();
    let location = peer.dir.path().join("locations").join(id.to_string());
    wikipedia(&store, 2, 1)?;
    build(&peer, &store, RowsPolicy::default()).await?;
    let offsets = fs::read_dir(
        peer.dir
            .path()
            .join("parts")
            .join(Segment::from_key(SITE).dir()),
    )?
    .flatten()
    .map(|e| e.path())
    .find(|p| p.extension().is_some_and(|e| e == "offsets"))
    .unwrap();
    for (file, shorten) in [
        (&location, false),
        (&location, true),
        (&warc, false),
        (&offsets, true),
        (&offsets, false),
    ] {
        let bytes = fs::read(file)?;
        if shorten {
            fs::write(file, &bytes[..1])?;
        } else {
            fs::remove_file(file)?;
        }
        let sql = "SELECT count(*),count(text) FROM documents";
        let mut run = start(&peer, sql).await?;
        if let Err(error) = run.next_rows().await {
            run = run
                .restart(
                    &peer.service,
                    sql,
                    store.readers(),
                    QueryLimits::of_this_machine().unwrap(),
                    error,
                )
                .await
                .map_err(anyhow::Error::msg)?;
        } else {
            anyhow::bail!("unreadable original went unnoticed");
        }
        assert!(!run.status.is_complete(), "{}", run.status);
        assert!(run.status.to_string().contains("damaged"));
        assert_eq!(
            collect(run).await?.0,
            [vec![Value::Integer(2), Value::Integer(1)]]
        );
        assert!(
            store
                .with_store(|s| s.damaged_files())
                .iter()
                .any(|(site, name)| site == SITE && name == file.to_str().unwrap())
        );
        fs::write(file, bytes)?;
        assert!(!store.with_store(|s| s.damaged(SITE)));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_damaged_indexer_can_still_answer_when_the_first_cannot_open_its_tables()
-> Result<()> {
    let [first, second, asker] = holders(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let stores = [indexed(&first).await?, indexed(&second).await?];
    let _reader = attach(&asker)?;
    for (peer, store) in [&first, &second].into_iter().zip(&stores) {
        damage_sealed(store)?;
        peer.doctor().await?;
    }
    let head = first
        .dir
        .path()
        .join("parts")
        .join(Segment::from_key(SITE).dir())
        .join(format!("parsed-v{}", owc_parse::PARSER_VERSION));
    fs::write(head, b"broken")?;
    let run = start(&asker, COUNT_SITE).await?;
    assert_eq!(run.workers(), [second.id()]);
    assert!(!run.status.is_complete());
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
    Ok(())
}
