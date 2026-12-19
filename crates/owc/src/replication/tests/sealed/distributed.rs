mod parity;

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
            &Part::whole_site("wikipedia.org"),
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
    owc_query::ask_snapshot(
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
    a.service.keep.compared(SITE, b.id());
    b.service.keep.compared("wikipedia.org", a.id());
    reader.service.keep.compared(SITE, a.id());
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
        fragments: owc_query::distributed::question(SQL, QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap()
            .distribute()
            .unwrap()
            .fragments,

        message_bytes: owc_query::distributed::MAX_MESSAGE,
    };
    let (_connection, mut reply) = b
        .service
        .begin(reader.id().into(), &Session::SqlV2(job))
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
        assert!(run.status.to_string().contains("2 of 2 peers answered"));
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
    for peer in [&a, &b] {
        post_to(peer, &reader)?;
    }
    for sql in ["SHOW TABLES", "DESCRIBE captures"] {
        let run = start(&reader, sql).await?;
        assert!(matches!(run.status, QueryStatus::Local(None)));
        assert!(run.workers().is_empty());
        assert!(!collect(run).await?.0.is_empty());
    }
    let sql = "SELECT count(*) FROM captures";
    let run = start(&a, sql).await?;
    assert!(run.status.to_string().starts_with("1 of 1 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    let run = start(&reader, sql).await?;
    assert!(run.status.to_string().starts_with("2 of 2 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    settings(&b, r#"{"cpu_millicores":0}"#)?;
    let run = start(&reader, sql).await?;
    assert!(run.status.to_string().starts_with("1 of 2 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(2)]]);
    Ok(())
}

fn post_to(peer: &Peer, reader: &Peer) -> Result<()> {
    peer.service.post_for_test();
    reader
        .service
        .fleets
        .admit(peer.id(), peer.service.fleets.own)?;
    reader
        .service
        .neighbours
        .lock()
        .unwrap()
        .set_contribution(peer.id(), Contribution::default());
    reader
        .service
        .receive_peer_report(peer.id(), &peer.service.own_peer_report().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_question_asks_only_peers_offering_storage() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let reader = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let _stores = [attach(&holder)?, attach(&other)?];
    settings(&other, r#"{"disk_bytes":0}"#)?;
    post_to(&holder, &reader)?;
    post_to(&other, &reader)?;
    let run = start(&reader, "SELECT count(*) FROM captures").await?;
    let asked: Vec<_> = reader
        .service
        .traffic
        .lock()
        .unwrap()
        .iter()
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(asked, [holder.id()]);
    assert_eq!(run.workers(), [holder.id()]);
    assert!(run.status.to_string().starts_with("1 of 1 peers answered"));
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(0)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_refuses_sql_when_the_asker_still_sees_its_old_storage_offer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let reader = Peer::new(&net, &lookup).await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    post_to(&a, &reader)?;
    post_to(&b, &reader)?;
    let (first, other) = if reader.service.keep.dispatcher(SITE)? == a.id() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let store = attach(first)?;
    let _other_store = attach(other)?;
    add_capture(&store, 1)?;
    build(first, &store, RowsPolicy::default()).await?;
    settings(first, r#"{"disk_bytes":0}"#)?;
    let run = start(&reader, "SELECT count(*) FROM captures").await?;
    assert!(run.status.to_string().starts_with("1 of 2 peers answered"));
    assert_eq!(run.workers(), [other.id()]);
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(0)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wide_question_skips_a_missing_site_then_ranks_again_after_a_peer_stops() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let reader = with_board(Peer::new(&net, &lookup).await, &[], &net, &lookup).await?;
    let mut peers = std::collections::BTreeMap::new();
    for _ in 0..13 {
        let peer = with_board(Peer::new(&net, &lookup).await, &[], &net, &lookup).await?;
        let store = attach(&peer)?;
        post_to(&peer, &reader)?;
        peers.insert(peer.id().to_string(), (peer, store));
    }
    let board: Vec<_> = reader
        .service
        .board_weights()
        .into_iter()
        .map(|(id, weight)| owc_ranking::Peer {
            id: id.to_string(),
            weight,
        })
        .collect();
    let order = owc_ranking::ranking(&board, SITE.as_bytes());
    for id in &order[1..3] {
        let (peer, store) = &peers[id];
        add_capture(store, 1)?;
        build(peer, store, RowsPolicy::default()).await?;
    }
    let sql = "SELECT count(*) FROM captures";
    let run = start(&reader, sql).await?;
    assert_eq!(run.workers().len(), 13);
    assert!(
        run.status
            .to_string()
            .starts_with("13 of 13 peers answered")
    );
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(0)]]);
    timeout(Duration::from_secs(30), async {
        let mut run = start(&reader, sql).await?;
        peers[&order[0]].0.router.shutdown().await?;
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
        assert!(
            run.status
                .to_string()
                .starts_with("12 of 13 peers answered")
        );
        assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asking_a_holder_waits_for_comparison_and_restarts_without_a_lost_worker() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &net, &lookup).await?;
    let b = with_board(b, &board, &net, &lookup).await?;
    let reader = with_board(reader, &board, &net, &lookup).await?;
    a.service.keep.changed(SITE);
    let stores = [a.attach()?, b.attach()?];
    let sql = "SELECT count(*) FROM captures WHERE site='example.com'";
    fails(&reader, sql, "0 of 1").await;
    tokio::select! {
        _ = a.service.keep.run(&a.service) => unreachable!(),
        done = timeout(Duration::from_secs(5),async {
            while [&a,&b].iter().any(|p| p.service.keep.agreement(SITE,p.id()).is_err()) {
                tokio::task::yield_now().await;
            }
        }) => done?,
    }
    for (peer, store) in [&a, &b].into_iter().zip(&stores) {
        add_capture(store, 1)?;
        build(peer, store, RowsPolicy::default()).await?;
    }
    let mut run = start(&reader, sql).await?;
    let (lost, other) = if run.workers() == [a.id()] {
        (&a, &b)
    } else {
        (&b, &a)
    };
    lost.router.shutdown().await?;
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
    assert_eq!(run.workers(), [other.id()]);
    assert_eq!(collect(run).await?.0, vec![vec![Value::Integer(1)]]);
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
