use super::*;
use owc_control::parsed::Selection;
use owc_crawl::{
    file::{CrawlFile, State},
    index::Index,
};

const SITE: &str = "books.test";
const QUESTION: &str = "SELECT c.capture_id, c.url, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.site = 'books.test' AND d.name = 'h1'";

async fn measure(
    reader: &Peer,
    plan: &parsed::Coverage,
) -> Result<(CaptureCoverage, usize, usize)> {
    let peer = &reader.service;
    peer.verified_crawls.lock().unwrap().clear();
    peer.traffic.lock().unwrap().clear();
    peer.requests.coverage_ids.store(0, Ordering::Relaxed);
    let start = std::time::Instant::now();
    let (counts, _) = peer
        .cover_records(
            Some(SITE),
            plan,
            &peer.roots(),
            &mut Default::default(),
            &mut (1 << 20),
            false,
        )
        .await?;
    let ids = peer.requests.coverage_ids.load(Ordering::Relaxed);
    let traffic = peer.traffic.lock().unwrap();
    let bytes = traffic.iter().map(|(_, n)| n).sum::<usize>();
    println!(
        "{counts:?}, {} requests, {bytes} bytes, {ids} IDs in {:?}",
        traffic.len(),
        start.elapsed()
    );
    Ok((counts, bytes, ids))
}

async fn parity(reader: &Peer, writers: &[&Peer], expected: CaptureCoverage) -> Result<()> {
    let peer = &reader.service;
    for writer in writers {
        writer.service.sql.scans.store(0, Ordering::Relaxed);
    }
    let mut plan = peer
        .coverage(
            Selection::Site(SITE.into()),
            peer.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    assert_eq!(plan.plan.views.len(), writers.len());
    assert_eq!(plan.captures, Some(expected));
    let (compact, bytes, candidates) = measure(reader, &plan).await?;
    assert_eq!(compact, expected);
    assert!(candidates <= 4);
    for writer in writers {
        assert_eq!(writer.service.sql.scans.load(Ordering::Relaxed), 0);
    }
    plan.fingerprints.clear();
    let (exact, full, ids) = measure(reader, &plan).await?;
    assert_eq!(exact, compact);
    assert_eq!(ids, expected.archived as usize * (writers.len() + 1));
    let reserved = writers
        .iter()
        .map(|w| sql::COVERAGE_BYTES - w.service.sql.inputs.available_permits())
        .sum::<usize>();
    println!(
        "{} writers, {reserved} bytes reserved for exact inputs",
        writers.len()
    );
    assert_eq!(
        reserved as u64,
        96 * plan.plan.views.iter().map(|v| v.committed).sum::<u64>()
    );
    assert!(
        bytes < 48 << 10 && (expected.archived < 500 || full > bytes * 4),
        "{bytes} vs {full}"
    );
    for writer in writers {
        assert_eq!(writer.service.sql.scans.load(Ordering::Relaxed), 1);
    }
    drop(plan);
    peer.verified_crawls.lock().unwrap().clear();
    let run = start(reader, &format!("{QUESTION} LIMIT 0")).await?;
    assert_eq!(run.status, QueryStatus::Shared(expected));
    assert!(collect(run).await?.0.is_empty());
    Ok(())
}

async fn live(n: usize) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let stores = [attach(&first)?, attach(&second)?];
    let writers = &[&first, &second];
    settings(&reader, r#"{"roles":[]}"#)?;
    settings(&second, r#"{"roles":["compute:sql"]}"#)?;
    for p in [&second, &reader] {
        p.service
            .routes([(first.id(), first.service.endpoint.addr())].into())?;
    }
    let mut db = Index::open(first.dir.path())?;
    let mut file = CrawlFile {
        id: "1p1".into(),
        pattern: "https://books.test/*".into(),
        from: None,
        limit: 10_000,
        state: State::Running,
    };
    db.start(&file, first.id(), first.service.fleets.own.binding)?;
    let part = Part::whole_site(SITE);
    let prepare = |i: usize| {
        let mut record = CaptureRecord::new(&format!("https://books.test/{i}"), i as i64, "1p1");
        let body = (i == 1 || i == n + 4).then_some(b"<h1>Books</h1>".as_slice());
        if body.is_some() {
            record.http_status = Some(200);
            record.format = Some("html".into());
        }
        stores[0].with_store(|s| s.prepare(record, body, body))
    };
    let mut ids = Vec::new();
    for i in 0..n {
        let capture = prepare(i)?;
        stores[i % 2].with_store(|s| s.keep_rows(&part, &capture))?;
        ids.push(capture.id());
    }
    db.append(
        "1p1",
        ids.iter()
            .step_by(2)
            .chain(ids.iter().skip(1).step_by(2).take(3))
            .copied()
            .map(Ok),
    )?;
    build(&first, &stores[0], RowsPolicy::default()).await?;
    publish(&first).await?;
    parity(
        &reader,
        &[&first],
        CaptureCoverage {
            ready: n as u64 / 2,
            archived: n as u64 / 2 + 3,
            ..Default::default()
        },
    )
    .await?;
    db.append("1p1", ids.into_iter().rev().map(Ok))?;
    build(&second, &stores[1], RowsPolicy::default()).await?;
    publish(&second).await?;
    let mut counts = CaptureCoverage {
        ready: n as u64,
        archived: n as u64,
        ..Default::default()
    };
    parity(&reader, writers, counts).await?;
    let arrival = prepare(n)?;
    stores[0].with_store(|s| s.keep_rows(&part, &arrival))?;
    db.append("1p1", [Ok(arrival.id())])?;
    seal(&first, &stores[0], 1, u64::MAX).await?;
    publish(&first).await?;
    counts.ready += 1;
    counts.archived += 1;
    parity(&reader, writers, counts).await?;
    for writer in writers {
        let (view, _) = owc_store::ReadView::open(writer.dir.path(), part.clone(), None)?;
        let (committed, ready) = view.inputs.unwrap();
        let checkpoint = minicbor::to_vec(&committed)?.len();
        let parsed = minicbor::to_vec(&ready)?.len();
        println!(
            "{} committed, {checkpoint} capture fingerprint and sketch bytes in checkpoint, {parsed} in parsed head",
            view.committed
        );
        assert!((checkpoint + parsed) as u64 <= owc_store::fingerprint::INPUT_BYTES);
    }
    let missing = [prepare(n + 1)?, prepare(n + 2)?, prepare(n + 3)?];
    let peer = &reader.service;
    let pinned = peer
        .coverage(
            Selection::Site(SITE.into()),
            peer.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    for capture in &missing {
        let catalogue = peer
            .catalogue(
                Some(SITE),
                None,
                &peer.roots(),
                &mut Default::default(),
                &mut (1 << 20),
            )
            .await?;
        db.append("1p1", [Ok(capture.id())])?;
        peer.requests.coverage_ids.store(0, Ordering::Relaxed);
        assert_eq!(
            peer.compare(&catalogue, &pinned, &mut (1 << 20)).await?,
            Some(counts)
        );
        assert_eq!(
            peer.requests.coverage_ids.load(Ordering::Relaxed),
            (counts.archived - counts.ready) as usize
        );
        counts.archived += 1;
    }
    drop(pinned);
    parity(&reader, writers, counts).await?;
    let mut old = reader
        .service
        .coverage(
            Selection::Site(SITE.into()),
            reader.service.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    let running = start(&reader, QUESTION).await?;
    assert_eq!(running.status, QueryStatus::Shared(counts));
    stores[1].with_store(|s| s.keep_rows(&part, &missing[0]))?;
    let extra = prepare(n + 4)?;
    stores[1].with_store(|s| s.keep_rows(&part, &extra))?;
    publish(&second).await?;
    counts.pending_outside = 1;
    parity(&reader, writers, counts).await?;
    seal(&second, &stores[1], 1, u64::MAX).await?;
    publish(&second).await?;
    let rows = collect(running).await?.0;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][2], Value::Text("Books".into()));
    assert_eq!(
        measure(&reader, &old).await?.0,
        CaptureCoverage {
            pending_outside: 0,
            ..counts
        }
    );
    old.fingerprints.values_mut().next().unwrap().0 = Hash::new(b"another version");
    assert!(
        measure(&reader, &old)
            .await
            .unwrap_err()
            .to_string()
            .contains("stale SQL assignment")
    );
    drop(old);
    assert_eq!(collect(start(&reader, QUESTION).await?).await?.0.len(), 2);
    counts.pending_outside = 0;
    counts.ready += 1;
    counts.ready_outside = 1;
    parity(&reader, writers, counts).await?;
    stores[0].with_store(|s| s.keep_rows(&part, &missing[1]))?;
    build(&first, &stores[0], RowsPolicy::default()).await?;
    publish(&first).await?;
    counts.ready += 1;
    parity(&reader, writers, counts).await?;
    file.id = "2p2".into();
    db.start(&file, first.id(), first.service.fleets.own.binding)?;
    let other = stores[0].with_store(|s| {
        s.prepare(
            CaptureRecord::new("https://books.test/another", (n + 5) as i64, "2p2"),
            None,
            None,
        )
    })?;
    stores[0].with_store(|s| s.keep_rows(&part, &other))?;
    db.append("2p2", [Ok(other.id())])?;
    build(&first, &stores[0], RowsPolicy::default()).await?;
    publish(&first).await?;
    counts.ready += 1;
    counts.archived += 1;
    parity(&reader, writers, counts).await?;
    let mut before_duplicate = reader
        .service
        .coverage(
            Selection::Site(SITE.into()),
            reader.service.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    for store in &stores {
        store.with_store(|s| s.keep_rows(&part, &missing[2]))?;
    }
    for writer in writers {
        publish(writer).await?;
    }
    fails(&reader, QUESTION, "duplicate SQL input").await;
    db.append("2p2", [Ok(extra.id())])?;
    assert!(measure(&reader, &before_duplicate).await.is_err());
    before_duplicate.fingerprints.clear();
    assert!(measure(&reader, &before_duplicate).await.is_err());
    Ok(())
}

#[tokio::test]
async fn changing_split_inputs_agree_with_exact_membership_even_without_result_rows() -> Result<()>
{
    live(126).await
}

#[tokio::test]
#[ignore]
async fn three_missing_out_of_a_thousand_do_not_require_a_thousand_ids() -> Result<()> {
    live(996).await
}
