use super::super::super::sql::Running;
use super::*;
use owc_store::Readers;

const HEADINGS: &str = "SELECT c.url, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.site = 'wikipedia.org' AND d.name = 'h2'";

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
    let mut record = CaptureRecord::new(url, n, "private-crawl");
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

async fn publish(peer: &Peer) -> Result<()> {
    peer.service
        .publish_parsed(&mut parsed::Publications::default())
        .await
}

async fn start(peer: &Peer, sql: &str) -> Result<Running> {
    peer.service
        .sql(
            sql,
            &peer.service.readers().unwrap_or_default(),
            QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .map_err(anyhow::Error::msg)
}

async fn collect(mut run: Running) -> Result<(Vec<Vec<Value>>, usize)> {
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
    let mut files = vec![];
    for p in peers {
        files.extend(owc_store::snapshot(p.dir.path())?);
    }
    let limits = QueryLimits::of_this_machine().unwrap();
    let answer = owc_query::ask_snapshot(
        files,
        sql,
        limits,
        tokio::time::Instant::now() + limits.time,
        Readers::new().enter(),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    Ok(rows(answer).await)
}

fn sorted(mut rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    rows.sort_by_cached_key(|r| format!("{r:?}"));
    rows
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn distributed_wikipedia() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let alice = Peer::new(&net, &lookup).await;
    let bob = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let replica = Peer::new(&net, &lookup).await;
    let unrelated = Peer::new(&net, &lookup).await;
    let a = attach(&alice)?;
    let b = attach(&bob)?;
    let _r = attach(&replica)?;
    let other = attach(&unrelated)?;
    let root = Servers::from([(index.id(), index.service.endpoint.addr())]);
    for p in [&alice, &bob, &charlie, &unrelated, &replica] {
        settings(p, r#"{"offered_roles":["compute:sql"]}"#)?;
        p.service.routes(root.clone())?;
    }
    visit(&other, 0)?;
    build(&unrelated, &other, RowsPolicy::default()).await?;
    publish(&unrelated).await?;
    let page = crate::saved_responses::saved_responses()
        .iter()
        .find(|p| p.id == "batch-001/r049")
        .unwrap();
    keep(&a, &page.url, 0, &page.body)?;
    wikipedia(&a, 1, 456)?;
    wikipedia(&a, 2, 456)?;
    build(&alice, &a, RowsPolicy::default()).await?;
    publish(&alice).await?;
    let count = HEADINGS.replace("c.url, d.text", "count(*)");
    let expected = reference(&[&alice], HEADINGS).await?;
    assert_eq!(expected.len(), 918);
    assert!(expected.contains(&vec![
        Value::Text(page.url.clone()),
        Value::Text("Standard codes".into())
    ]));
    for sql in [HEADINGS, &count] {
        let running = start(&charlie, sql).await?;
        assert_eq!(running.workers(), [alice.id()]);
        assert_eq!(
            sorted(collect(running).await?.0),
            sorted(reference(&[&alice], sql).await?)
        );
    }
    let pause = a.readers().pause();
    let old = start(&charlie, HEADINGS).await?;
    wikipedia(&a, 3, 456)?;
    seal(&alice, &a, 1, u64::MAX).await?;
    drop(pause);
    assert_eq!(sorted(collect(old).await?.0), sorted(expected));
    settings(
        &alice,
        r#"{"offered_roles":["compute:sql","storage:index"]}"#,
    )?;
    settings(
        &replica,
        r#"{"offered_roles":["compute:sql","storage:index"]}"#,
    )?;
    assert_eq!(
        alice
            .service
            .maintain_parts(&[replica.offer(ROLES)].into(), 0)
            .await?
            .protected,
        1
    );
    publish(&alice).await?;
    publish(&replica).await?;
    keep(&b, &page.url, 6, &page.body)?;
    wikipedia(&b, 1, 456)?;
    wikipedia(&b, 5, 456)?;
    build(&bob, &b, RowsPolicy::default()).await?;
    publish(&bob).await?;
    idle(&alice).await?;
    let (direct, other) = alice.service.sql.traffic(charlie.id());
    assert!(direct > 0 && other == 0);
    let distinct = HEADINGS.replace("c.url, d.text", "count(distinct c.url)");
    let top = format!("{HEADINGS} ORDER BY d.text,c.url LIMIT 10");
    let zero = HEADINGS.replace("'h2'", "'private-search'");
    let latest = "SELECT url, observed_at FROM (SELECT url,observed_at,row_number() over (partition by url order by observed_at desc,capture_id) AS pos FROM captures WHERE site='wikipedia.org') WHERE pos=1 ORDER BY url";
    let mut sizes = vec![];
    let offset = format!("{HEADINGS} ORDER BY d.text,c.url LIMIT 7 OFFSET 9");
    for sql in [HEADINGS, &count, &distinct, &top, &zero, latest, &offset] {
        let running = start(&charlie, sql).await?;
        assert_eq!(running.workers().len(), 2);
        assert!(running.workers().contains(&bob.id()));
        let (found, bytes) = collect(running).await?;
        let single = reference(&[&alice, &bob], sql).await?;
        if sql == top || sql == latest || sql == offset {
            assert_eq!(found, single);
        } else {
            assert_eq!(sorted(found), sorted(single));
        }
        let mut direct = 0;
        let mut exchanges = 0;
        for peer in [&alice, &bob, &replica] {
            idle(peer).await?;
            let (requester, worker) = peer.service.sql.traffic(charlie.id());
            direct += requester;
            exchanges += worker;
        }
        println!("holder links: {direct} bytes with Charlie, {exchanges} bytes with other workers");
        assert!(direct >= bytes);
        assert_eq!(exchanges, 0);
        sizes.push(bytes);
    }
    assert!(sizes[1] < sizes[0] && sizes[3] < sizes[0]);
    assert!(unrelated.service.sql.plans.lock().unwrap().is_empty());
    assert!(owc_store::snapshot(charlie.dir.path())?.is_empty());
    let plans = bob.service.sql.plans.lock().unwrap().clone();
    println!(
        "holder: {}\ncount: {}\ncoordinator: {}",
        plans[0],
        plans[1],
        charlie.service.sql.plans.lock().unwrap()[4]
    );
    assert!(
        plans[0].contains("JoinExec")
            && plans[0].contains("DomExec")
            && !plans[0].contains("Network")
    );
    assert!(plans[1].contains("AggregateExec"));
    let mixed = start(&bob, &count).await?;
    assert_eq!(mixed.workers().len(), 1);
    assert_eq!(collect(mixed).await?.0, [vec![Value::Integer(2292)]]);
    let limited = start(
        &bob,
        "SELECT count(*) FROM captures WHERE site='wikipedia.org' LIMIT 1",
    )
    .await?;
    assert_eq!(collect(limited).await?.0, [vec![Value::Integer(7)]]);
    let limited = start(
        &charlie,
        "SELECT url FROM captures WHERE site='wikipedia.org' LIMIT 1",
    )
    .await?;
    assert_eq!(collect(limited).await?.0.len(), 1);
    for sql in [
        "SELECT url FROM captures WHERE site='wikipedia.org' ORDER BY url LIMIT 100001",
        "SELECT url FROM captures WHERE site='wikipedia.org' AND url LIKE '%wiki%' AND observed_at < '2026-01-01' ORDER BY url",
        "SELECT count(*) FROM (SELECT url FROM captures LIMIT 2) t",
    ] {
        let (found, _) = collect(start(&charlie, sql).await?).await?;
        assert_eq!(found, reference(&[&alice, &bob], sql).await?);
    }
    let total = format!("SELECT count(*) FROM ({top}) t");
    let limited = start(&charlie, &total).await?;
    assert_eq!(collect(limited).await?.0, [vec![Value::Integer(10)]]);
    settings(&alice, r#"{"memory_bytes":16777216}"#)?;
    let from_copy = start(&charlie, &count).await?;
    assert!(from_copy.workers().contains(&replica.id()));
    assert_eq!(collect(from_copy).await?.0, [vec![Value::Integer(2292)]]);
    settings(
        &alice,
        r#"{"offered_roles":["compute:sql","storage:index"]}"#,
    )?;
    wikipedia(&a, 4, 1)?;
    assert_eq!(
        collect(start(&charlie, &count).await?).await?.0,
        [vec![Value::Integer(2292)]]
    );
    build(&alice, &a, RowsPolicy::default()).await?;
    publish(&alice).await?;
    let fresh = start(&charlie, &count).await?;
    assert!(fresh.workers().contains(&alice.id()) && !fresh.workers().contains(&replica.id()));
    assert_eq!(collect(fresh).await?.0, [vec![Value::Integer(2293)]]);
    let db = rusqlite::Connection::open(index.dir.path().join(parsed::DATABASE))?;
    assert_eq!(
        db.execute(
            "UPDATE entries SET issued=0 WHERE level=-1 AND holder=?",
            [alice.id().as_bytes()]
        )?,
        1
    );
    fails(&charlie, &count, "incomplete").await;
    publish(&alice).await?;
    settings(&bob, r#"{"offered_roles":[]}"#)?;
    assert!(
        start(&charlie, &count)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("incomplete")
    );
    for p in [&bob, &replica, &charlie] {
        let entries = p.service.sql_status();
        assert!(entries.len() <= 2 * 3 * 4);
        let stats = serde_json::to_string(&entries)?;
        println!("{stats}");
        assert!(!stats.contains("wikipedia") && !stats.contains("private-search"));
    }
    Ok(())
}

async fn idle(p: &Peer) -> Result<()> {
    let readers = p.service.readers().unwrap();
    timeout(Duration::from_secs(10), async {
        while p.service.sql.free() != 2
            || p.service.pins.available_permits() != routes::CONTACTS
            || p.service.sql.inputs.available_permits() != sql::COVERAGE_BYTES
            || !readers.clear_of(readers.last_entered())
        {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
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
async fn distributed_failures_discard_partial_output_and_release_snapshots() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let alice = Peer::new(&net, &lookup).await;
    let bob = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    charlie.service.shared()?;
    for sql in ["SHOW TABLES", "DESCRIBE captures", "DESCRIBE pages"] {
        let schema = start(&charlie, sql).await?;
        assert!(schema.workers().is_empty());
        assert!(!collect(schema).await?.0.is_empty());
    }
    fails(&charlie, HEADINGS, "incomplete").await;
    let a = attach(&alice)?;
    let b = attach(&bob)?;
    for p in [&alice, &bob, &charlie] {
        settings(p, r#"{"offered_roles":["compute:sql"]}"#)?;
        p.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    wikipedia(&a, 1, 456)?;
    publish(&alice).await?;
    fails(&charlie, HEADINGS, "incomplete").await;
    build(&alice, &a, RowsPolicy::default()).await?;
    publish(&alice).await?;
    let coverage = charlie
        .service
        .coverage(
            owc_control::parsed::Selection::All,
            charlie.service.roots(),
            false,
            true,
        )
        .await?;
    let work = coverage.assign(charlie.id())?.remove(&alice.id()).unwrap();
    let fragment =
        owc_query::distributed::question(HEADINGS, QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap()
            .distribute()
            .unwrap()
            .fragment;
    let job = super::super::super::sql::Job { work, fragment };
    settings(&alice, r#"{"offered_roles":[]}"#)?;
    assert!(matches!(
        charlie
            .service
            .ask(alice.id().into(), Request::SqlV1(job.clone()))
            .await?,
        Reply::Refused
    ));
    settings(&alice, r#"{"offered_roles":["compute:sql"]}"#)?;
    wikipedia(&a, 2, 456)?;
    assert!(matches!(
        charlie
            .service
            .ask(alice.id().into(), Request::SqlV1(job))
            .await?,
        Reply::Ready
    ));
    drop(coverage);
    idle(&alice).await?;
    assert_eq!(
        collect(start(&charlie, HEADINGS).await?).await?.0.len(),
        456
    );
    build(&alice, &a, RowsPolicy::default()).await?;
    publish(&alice).await?;
    settings(&alice, r#"{"cpu_millicores":0}"#)?;
    fails(&charlie, HEADINGS, "incomplete").await;
    settings(&alice, r#"{"memory_bytes":16777216}"#)?;
    fails(&charlie, HEADINGS, "incomplete").await;
    settings(&alice, r#"{"offered_roles":["compute:sql"]}"#)?;
    let local = start(&alice, HEADINGS).await?;
    assert!(local.workers().is_empty());
    assert_eq!(collect(local).await?.0.len(), 912);
    fails(
        &charlie,
        "SELECT a.url FROM captures a JOIN captures b ON a.url=b.url",
        "unsupported remote",
    )
    .await;
    wikipedia(&b, 3, 456)?;
    build(&bob, &b, RowsPolicy::default()).await?;
    publish(&bob).await?;
    alice.service.sql.limit.store(8000, Relaxed);
    fails(&charlie, HEADINGS, "worker SQL transfer limit").await;
    idle(&alice).await?;
    idle(&bob).await?;
    assert!(
        alice
            .service
            .sql_status()
            .iter()
            .any(|s| s.outcome == "limit")
    );
    alice.service.sql.limit.store(usize::MAX, Relaxed);
    charlie.service.sql.limit.store(16000, Relaxed);
    fails(&charlie, HEADINGS, "coordinator SQL transfer limit").await;
    idle(&alice).await?;
    idle(&bob).await?;
    charlie.service.sql.limit.store(usize::MAX, Relaxed);
    let pause = b.readers().pause();
    let run = start(&charlie, HEADINGS).await?;
    drop(run);
    drop(pause);
    idle(&alice).await?;
    idle(&bob).await?;
    let pause = b.readers().pause();
    bob.service.sql.deadline_ms.store(1000, Relaxed);
    fails(&charlie, HEADINGS, "worker SQL time limit").await;
    bob.service.sql.deadline_ms.store(u64::MAX, Relaxed);
    drop(pause);
    idle(&alice).await?;
    idle(&bob).await?;
    let pause = b.readers().pause();
    let mut run = start(&charlie, HEADINGS).await?;
    let first = timeout(Duration::from_secs(10), run.next_rows())
        .await?
        .map_err(anyhow::Error::msg)?
        .unwrap();
    assert!(!first.is_empty() && first.len() < 1368);
    bob.router.shutdown().await?;
    drop(pause);
    let error = loop {
        match run.next_rows().await {
            Ok(Some(_)) => (),
            Ok(None) => panic!("accepted a partial answer after the holder stopped"),
            Err(e) => break e,
        }
    };
    assert!(error.contains("discard partial"), "{error}");
    run.finish(&Err(Some(error)));
    drop(run);
    idle(&alice).await?;
    idle(&bob).await?;
    let stats = serde_json::to_string(&charlie.service.sql_status())?;
    assert!(stats.contains("cancelled") && stats.contains("failed") && stats.contains("limit"));
    fails(&charlie, HEADINGS, "incomplete").await;
    Ok(())
}

#[tokio::test]
async fn overlapping_partial_replicas_cover_each_split_child_once() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let left = Peer::new(&net, &lookup).await;
    let right = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    let _left = attach(&left)?;
    let _right = attach(&right)?;
    settings(&charlie, r#"{"offered_roles":[]}"#)?;
    for peer in [&left, &right, &charlie] {
        peer.service.routes(
            [&left, &right]
                .map(|p| (p.id(), p.service.endpoint.addr()))
                .into(),
        )?;
    }
    for n in 0..3 {
        visit(&store, n)?;
    }
    seal(&writer, &store, 1, 1).await?;
    let expected = reference(&[&writer], SQL).await?;
    assert_eq!(expected.len(), 3);
    writer.service.maintain_parts(&BTreeMap::new(), 0).await?;
    let folder = sealed::folders(writer.dir.path(), true)?.remove(0);
    let source = folder.file_name().unwrap().to_str().unwrap().parse()?;
    let catalog = Catalog::read(&folder)?;
    assert_eq!(catalog.active.len(), 3);
    for (peer, range) in [(&left, 0..2), (&right, 1..3)] {
        for entry in &catalog.active[range] {
            let key = parsed::PartKey::new(source, entry)?;
            let receipts = [(writer.id(), writer.service.statement(key, true))].into();
            let reply = writer
                .service
                .ask(peer.id().into(), Request::KeepPart(key, receipts))
                .await?;
            assert!(matches!(reply, Reply::State(s) if s.stored));
        }
        publish(peer).await?;
        if peer.id() == left.id() {
            fails(&charlie, SQL, "incomplete").await;
        }
    }
    let run = start(&charlie, SQL).await?;
    assert_eq!(run.workers().len(), 2);
    assert_eq!(collect(run).await?.0, expected);
    let mixed = start(&left, SQL).await?;
    assert_eq!(mixed.workers(), [right.id()]);
    assert_eq!(collect(mixed).await?.0, expected);
    Ok(())
}

#[tokio::test]
async fn a_cached_non_index_offer_does_not_prove_another_peer_is_online() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let neighbour = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    visit(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    publish(&writer).await?;
    settings(&neighbour, r#"{"offered_roles":[]}"#)?;
    let (id, offer) = neighbour.offer(&[]);
    writer.service.neighbours.lock().unwrap().offer(id, offer);
    assert_eq!(collect(start(&writer, SQL).await?).await?.0.len(), 1);
    neighbour.router.shutdown().await?;
    fails(&writer, SQL, "incomplete").await;
    Ok(())
}

#[tokio::test]
async fn thirteen_sites_on_one_holder_need_one_availability_request() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    for peer in [&writer, &charlie] {
        settings(peer, r#"{"offered_roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    for n in 0..13 {
        let site = format!("example{n}.com");
        store.with_store(|s| {
            s.record_response(
                &Part::whole_site(&site),
                CaptureRecord::new(&format!("https://{site}/"), n, "crawl"),
                None,
                None,
            )
        })?;
    }
    build(&writer, &store, RowsPolicy::default()).await?;
    publish(&writer).await?;
    let sql = "SELECT DISTINCT crawl, site FROM captures";
    let run = start(&charlie, sql).await?;
    assert_eq!(run.workers(), [writer.id()]);
    assert_eq!(collect(run).await?.0.len(), 13);
    assert_eq!(
        charlie
            .service
            .traffic
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| *id == writer.id())
            .count(),
        1
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_top_k_result_can_span_many_flight_messages() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&charlie, r#"{"offered_roles":[]}"#)?;
    charlie
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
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
    publish(&writer).await?;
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
    settings(&writer, r#"{"memory_bytes":33554432,"disk_bytes":0}"#)?;
    fails(&charlie, sql, "worker SQL memory limit").await;
    idle(&writer).await?;
    assert!(
        writer
            .service
            .sql_status()
            .iter()
            .any(|e| e.outcome == "limit")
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

#[tokio::test]
async fn a_pinned_assignment_survives_publication_and_retirement_until_the_reader_finishes()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"offered_roles":[]}"#)?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    visit(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    let expected = reference(&[&writer], SQL).await?;
    publish(&writer).await?;
    let gate = writer.service.reply_gate.lock().await;
    let planning = reader.service.coverage(
        owc_control::parsed::Selection::All,
        reader.service.roots(),
        false,
        true,
    );
    tokio::pin!(planning);
    tokio::select! {
        reached = timeout(Duration::from_secs(5),writer.service.reached_gate.notified()) => reached?,
        _ = &mut planning => panic!("skipped the published head"),
    }
    for n in 2..=3 {
        visit(&store, n)?;
        build(&writer, &store, RowsPolicy::default()).await?;
        publish(&writer).await?;
    }
    drop(gate);
    let plan = timeout(Duration::from_secs(5), planning).await??;
    let work = plan.assign(reader.id())?.remove(&writer.id()).unwrap();
    for n in 4..=12 {
        visit(&store, n)?;
        if n <= 5 {
            seal(&writer, &store, 1, 1).await?;
        }
        publish(&writer).await?;
    }
    let guard = store.readers().enter();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let files = writer
        .service
        .open_assigned(work.clone(), None, &guard, deadline)
        .await?;
    drop(plan);
    let limits = QueryLimits::of_this_machine().unwrap();
    let answer = owc_query::ask_snapshot(
        files,
        SQL,
        limits,
        tokio::time::Instant::now() + limits.time,
        guard,
    )
    .await
    .map_err(anyhow::Error::msg)?;
    assert_eq!(rows(answer).await, expected);
    idle(&writer).await?;
    assert!(
        writer
            .service
            .open_assigned(work, None, &store.readers().enter(), deadline)
            .await
            .is_err()
    );
    assert_eq!(collect(start(&reader, SQL).await?).await?.0.len(), 5);
    Ok(())
}

#[tokio::test]
async fn an_announced_head_remains_readable_after_the_directory_loses_its_acknowledgement()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let directory = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"offered_roles":[]}"#)?;
    settings(&writer, r#"{"offered_roles":["compute:sql"]}"#)?;
    for peer in [&writer, &reader] {
        peer.service
            .routes([(directory.id(), directory.service.endpoint.addr())].into())?;
    }
    visit(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    directory
        .service
        .lose_acceptance
        .store(true, Ordering::Relaxed);
    assert!(publish(&writer).await.is_err());
    assert_eq!(collect(start(&reader, SQL).await?).await?.0.len(), 1);
    idle(&writer).await
}

#[tokio::test]
async fn only_the_ready_prefix_counts_even_when_progress_lags_and_the_query_matches_nothing()
-> Result<()> {
    use owc_control::{QueryStatus, VisitCoverage};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"offered_roles":[]}"#)?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    let mut db = super::super::permanent::start(&writer)?;
    let part = Part::whole_site("example.org");
    let mut visits = Vec::new();
    for n in 1..=100 {
        let mut record = CaptureRecord::new(&format!("https://example.org/{n}"), n, "1p1");
        record.format = Some("html".into());
        record.http_status = Some(200);
        let body = format!("<h1>Heading {n}</h1>");
        visits.push(
            store
                .with_store(|s| s.prepare(record, Some(body.as_bytes()), Some(body.as_bytes())))?,
        );
    }
    db.append("1p1", visits.iter().map(|v| Ok(v.id())))?;
    for visit in &visits[..97] {
        store.with_store(|s| s.keep_rows(&part, visit))?;
    }
    build(&writer, &store, RowsPolicy::default()).await?;
    store.with_store(|s| s.keep_rows(&part, &visits[97]))?;
    publish(&writer).await?;
    assert_eq!(db.record("1p1")?.unwrap().0.indexed, 0);
    let headings = "SELECT c.capture_id, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.site='example.org' AND d.name='h1' ORDER BY c.observed_at";
    let expected = visits[..97]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            vec![
                Value::Text(owc_store::hex(&v.id())),
                Value::Text(format!("Heading {}", i + 1)),
            ]
        })
        .collect::<Vec<_>>();
    let status = QueryStatus::Shared(VisitCoverage {
        ready: 97,
        archived: 100,
        ..Default::default()
    });
    writer.service.short_reply.store(true, Ordering::Relaxed);
    fails(&reader, headings, "unknown visit coverage").await;
    for (sql, rows) in [
        (format!("{headings} LIMIT 1"), expected[..1].to_vec()),
        (format!("{headings} LIMIT 0"), vec![]),
        (headings.replace("'h1'", "'h9'"), vec![]),
        (
            "SELECT count(*) FROM captures WHERE site='example.org'".into(),
            vec![vec![Value::Integer(97)]],
        ),
        (headings.into(), expected),
    ] {
        let run = timeout(Duration::from_secs(10), start(&reader, &sql)).await??;
        assert_eq!(run.status, status);
        assert_eq!(collect(run).await?.0, rows);
    }
    let raw = rusqlite::Connection::open(writer.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute(
        "UPDATE members SET capture=? WHERE ordinal=99",
        [[42u8; 32]],
    )?;
    fails(&reader, headings, "damaged crawl membership").await;
    raw.execute("DELETE FROM members WHERE ordinal=99", [])?;
    fails(&reader, headings, "missing crawl membership").await;
    Ok(())
}

#[tokio::test]
async fn cancelling_plans_releases_the_holders_limited_reservations() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"offered_roles":[]}"#)?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    visit(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    publish(&writer).await?;
    let mut plans = Vec::new();
    for _ in 0..routes::CONTACTS {
        let plan = reader
            .service
            .coverage(
                owc_control::parsed::Selection::All,
                reader.service.roots(),
                false,
                true,
            )
            .await?;
        plan.assign(reader.id())?;
        plans.push(plan);
    }
    assert_eq!(writer.service.pins.available_permits(), 0);
    fails(&reader, SQL, "capacity").await;
    drop(plans);
    idle(&writer).await?;
    assert_eq!(collect(start(&reader, SQL).await?).await?.0.len(), 1);
    idle(&writer).await
}

#[tokio::test]
async fn membership_batches_share_one_check_per_pinned_writer_and_reject_duplicates() -> Result<()>
{
    use owc_control::{QueryStatus, VisitCoverage, parsed::Selection};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let a = attach(&first)?;
    let b = attach(&second)?;
    settings(&reader, r#"{"offered_roles":[]}"#)?;
    settings(&second, r#"{"offered_roles":["compute:sql"]}"#)?;
    for peer in [&reader, &second] {
        peer.service
            .routes([(first.id(), first.service.endpoint.addr())].into())?;
    }
    let mut db = super::super::permanent::start(&first)?;
    let part = Part::whole_site("example.org");
    let capture = |n| {
        a.with_store(|s| {
            s.prepare(
                CaptureRecord::new("https://example.org/", n, "1p1"),
                None,
                None,
            )
        })
    };
    let left = capture(1)?;
    let right = capture(2)?;
    a.with_store(|s| s.keep_rows(&part, &left))?;
    b.with_store(|s| s.keep_rows(&part, &right))?;
    for (peer, store) in [(&first, &a), (&second, &b)] {
        build(peer, store, RowsPolicy::default()).await?;
        publish(peer).await?;
    }
    let roots = reader.service.roots();
    let site = "example.org";
    let plan = reader
        .service
        .coverage(Selection::Site(site.into()), roots.clone(), false, true)
        .await?;
    assert_eq!(plan.plan.views.len(), 2);
    let missing = (0..255u32).map(|n| Ok(*blake3::hash(&n.to_le_bytes()).as_bytes()));
    db.append(
        "1p1",
        [Ok(left.id())]
            .into_iter()
            .chain(missing)
            .chain([Ok(right.id())]),
    )?;
    let busy = second.service.sql.workers.try_acquire_many(2)?;
    let err = reader
        .service
        .cover_records(
            Some(site),
            &plan,
            &roots,
            &mut Default::default(),
            &mut (1 << 20),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("capacity"), "{err}");
    drop(busy);
    drop(plan);
    idle(&first).await?;
    idle(&second).await?;
    for peer in [&first, &second] {
        peer.service.sql.scans.store(0, Ordering::Relaxed);
    }
    let sql = "SELECT count(*) FROM captures WHERE site='example.org'";
    let run = timeout(Duration::from_secs(10), start(&reader, sql)).await??;
    assert_eq!(
        run.status,
        QueryStatus::Shared(VisitCoverage {
            ready: 2,
            archived: 257,
            ..Default::default()
        })
    );
    assert_eq!(collect(run).await?.0, [vec![Value::Integer(2)]]);
    for peer in [&first, &second] {
        idle(peer).await?;
        assert_eq!(peer.service.sql.scans.load(Ordering::Relaxed), 1);
    }
    b.with_store(|s| s.keep_rows(&part, &left))?;
    build(&second, &b, RowsPolicy::default()).await?;
    publish(&second).await?;
    fails(&reader, sql, "duplicate SQL input").await;
    Ok(())
}
