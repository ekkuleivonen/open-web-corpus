mod fingerprints;
mod live;
mod parity;

use super::super::super::sql::Running;
use super::*;
use owc_control::{CaptureCoverage, QueryStatus};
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

async fn publish(peer: &Peer) -> Result<()> {
    peer.service
        .publish_parsed(&mut parsed::Publications::default())
        .await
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
        settings(p, r#"{"roles":["compute:sql"]}"#)?;
        p.service.routes(root.clone())?;
    }
    add_capture(&other, 0)?;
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
    settings(&alice, r#"{"roles":["compute:sql","storage:index"]}"#)?;
    settings(&replica, r#"{"roles":["compute:sql","storage:index"]}"#)?;
    assert_eq!(
        alice
            .service
            .maintain_parts(&[replica.contribution(ROLES)].into(), 0)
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
    let explain = start(&charlie, &format!("EXPLAIN {HEADINGS}")).await?;
    assert_eq!(explain.workers().len(), 2);
    assert!(!explain.workers().contains(&unrelated.id()));
    assert!(
        collect(explain)
            .await?
            .0
            .iter()
            .any(|r| matches!(&r[1], Value::Text(plan) if plan.contains("AssignedSnapshotExec")))
    );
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
    settings(&alice, r#"{"roles":["compute:sql","storage:index"]}"#)?;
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
    settings(&bob, r#"{"roles":[]}"#)?;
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
    wait_for_sql(&p.service).await
}

pub async fn wait_for_sql(service: &Replication) -> Result<()> {
    let readers = service.readers().unwrap();
    timeout(Duration::from_secs(10), async {
        while service.sql.free() != 2
            || service.pins.available_permits() != routes::CONTACTS
            || service.sql.inputs.available_permits() != sql::COVERAGE_BYTES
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
    Replication::mark_shared(charlie.dir.path())?;
    for sql in ["SHOW TABLES", "DESCRIBE captures", "DESCRIBE pages"] {
        let schema = start(&charlie, sql).await?;
        assert!(schema.workers().is_empty());
        assert!(!collect(schema).await?.0.is_empty());
    }
    fails(
        &charlie,
        r#"SELECT "transfer limit" FROM captures"#,
        "transfer limit",
    )
    .await;
    assert!(
        charlie
            .service
            .sql_status()
            .iter()
            .all(|entry| entry.limiting_resource.is_none())
    );
    fails(&charlie, HEADINGS, "incomplete").await;
    let a = attach(&alice)?;
    let b = attach(&bob)?;
    for p in [&alice, &bob, &charlie] {
        settings(p, r#"{"roles":["compute:sql"]}"#)?;
        p.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    wikipedia(&a, 1, 456)?;
    publish(&alice).await?;
    fails(&charlie, HEADINGS, "no queryable captures yet").await;
    build(&alice, &a, RowsPolicy::default()).await?;
    publish(&alice).await?;
    let coverage = charlie
        .service
        .coverage(
            owc_control::parsed::Selection::All,
            charlie.service.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    let work = coverage.assign(charlie.id())?.remove(&alice.id()).unwrap();
    let fragments =
        owc_query::distributed::question(HEADINGS, QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap()
            .distribute(&[])
            .unwrap()
            .fragments;
    let job = super::super::super::sql::Job {
        work: super::super::super::sql::Work::Published(work),
        fragments,
        check_crawls: false,
        message_bytes: owc_query::distributed::MAX_MESSAGE,
    };
    settings(&alice, r#"{"roles":[]}"#)?;
    assert!(matches!(
        charlie
            .service
            .exchange(alice.id().into(), Session::SqlV2(job.clone()))
            .await?,
        Reply::Refused
    ));
    settings(&alice, r#"{"roles":["compute:sql"]}"#)?;
    let mut empty = job.clone();
    empty.fragments.clear();
    assert!(matches!(
        charlie
            .service
            .exchange(alice.id().into(), Session::SqlV2(empty))
            .await?,
        Reply::Refused
    ));
    let mut forbidden = job.clone();
    let mut encoded = serde_json::to_value(&job.fragments[0])?;
    let mut plan: Vec<u8> = serde_json::from_value(encoded["plan"].take())?;
    let at = plan.windows(8).position(|s| s == b"captures").unwrap();
    plan[at..at + 8].copy_from_slice(b"private_");
    encoded["plan"] = serde_json::to_value(plan)?;
    forbidden.fragments.push(serde_json::from_value(encoded)?);
    assert!(matches!(
        charlie
            .service
            .exchange(alice.id().into(), Session::SqlV2(forbidden))
            .await?,
        Reply::Refused
    ));
    wikipedia(&a, 2, 456)?;
    assert!(matches!(
        charlie
            .service
            .exchange(alice.id().into(), Session::SqlV2(job))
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
    settings(&alice, r#"{"roles":["compute:sql"]}"#)?;
    let local = start(&alice, HEADINGS).await?;
    assert!(local.workers().is_empty());
    assert_eq!(collect(local).await?.0.len(), 912);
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
            .any(|s| s.limiting_resource.as_deref() == Some("transfer"))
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
    let mut db = owc_crawl::index::Index::open(index.dir.path())?;
    db.start(
        &owc_crawl::file::CrawlFile {
            id: "1p1".into(),
            pattern: "https://en.wikipedia.org/*".into(),
            from: None,
            limit: 4,
            state: owc_crawl::file::State::Running,
        },
        index.id(),
        index.service.fleets.own.binding,
    )?;
    let part = Part::whole_site("wikipedia.org");
    for store in [&a, &b] {
        let records = store.with_store(|s| s.records(&part))?;
        db.append("1p1", records.iter().map(|row| Ok(row.capture_id)))?;
    }
    db.append("1p1", [Ok([1; 32])])?;
    let pause = b.readers().pause();
    let mut run = start(&charlie, HEADINGS).await?;
    assert_eq!(
        run.status,
        QueryStatus::Shared(CaptureCoverage {
            ready: 3,
            archived: 4,
            ..Default::default()
        })
    );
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
    assert!(
        error.contains("required SQL worker disconnected") && error.contains("discard partial"),
        "{error}"
    );
    run.finish(&Err(Some(error)));
    drop(run);
    idle(&alice).await?;
    idle(&bob).await?;
    let entries = charlie.service.sql_status();
    assert!(entries.iter().any(|s| {
        s.outcome == "cancelled"
            && s.operations
                .as_ref()
                .is_some_and(|ops| ops.contains_key("holder_capture_join"))
    }));
    let stats = serde_json::to_string(&entries)?;
    for private in [
        "SELECT",
        "wikipedia",
        "h2",
        &alice.id().to_string(),
        &bob.id().to_string(),
    ] {
        assert!(!stats.contains(private));
    }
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
    settings(&charlie, r#"{"roles":[]}"#)?;
    for peer in [&left, &right, &charlie] {
        peer.service.routes(
            [&left, &right]
                .map(|p| (p.id(), p.service.endpoint.addr()))
                .into(),
        )?;
    }
    for n in 0..3 {
        add_capture(&store, n)?;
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
                .exchange(peer.id().into(), Session::KeepPart(key, receipts))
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
async fn a_cached_non_index_contribution_does_not_prove_another_peer_is_online() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let neighbour = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    add_capture(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    publish(&writer).await?;
    settings(&neighbour, r#"{"roles":[]}"#)?;
    let (id, contribution) = neighbour.contribution(&[]);
    writer
        .service
        .neighbours
        .lock()
        .unwrap()
        .set_contribution(id, contribution);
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
        settings(peer, r#"{"roles":["compute:sql"]}"#)?;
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
    fails(
        &charlie,
        "SELECT count(*) FROM captures JOIN crawls USING(crawl)",
        "invalid crawl ID",
    )
    .await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_top_k_result_can_span_many_flight_messages() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let charlie = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&charlie, r#"{"roles":[]}"#)?;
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
    repeated_scans_share_one_limit(&charlie, &writer).await?;
    cancelling_a_spilled_sort(&charlie, &writer).await?;
    settings(&writer, r#"{"memory_bytes":33554432,"disk_bytes":0}"#)?;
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
    a.service.keep.as_ref().unwrap().compared(SITE, b.id());
    b.service
        .keep
        .as_ref()
        .unwrap()
        .compared("wikipedia.org", a.id());
    reader.service.keep.as_ref().unwrap().compared(SITE, a.id());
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
            .distribute(&[])
            .unwrap()
            .fragments,
        check_crawls: false,
        message_bytes: owc_query::distributed::MAX_MESSAGE,
    };
    assert!(matches!(
        b.service
            .exchange(reader.id().into(), Session::SqlV2(job))
            .await?,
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
    settings(&b, r#"{"roles":[]}"#)?;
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
    a.service.keep.as_ref().unwrap().changed(SITE);
    let stores = [a.attach()?, b.attach()?];
    let sql = "SELECT count(*) FROM captures WHERE site='example.com'";
    fails(&reader, sql, "0 of 1").await;
    tokio::select! {
        _ = a.service.keep.as_ref().unwrap().run(&a.service) => unreachable!(),
        done = timeout(Duration::from_secs(5),async {
            while [&a,&b].iter().any(|p| p.service.keep.as_ref().unwrap().agreement(SITE,p.id()).is_err()) {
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
