use super::super::super::permanent;
use super::*;
use owc_control::parsed::Selection;
use owc_parse::PARSER_VERSION;

#[tokio::test]
async fn a_pinned_assignment_survives_publication_and_retirement_until_the_reader_finishes()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"roles":[]}"#)?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    add_capture(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    let expected = reference(&[&writer], SQL).await?;
    publish(&writer).await?;
    let gate = writer.service.reply_gate.lock().await;
    let planning =
        reader
            .service
            .coverage(Selection::All, reader.service.roots(), parsed::Scope::Sql);
    tokio::pin!(planning);
    tokio::select! {
        reached = timeout(Duration::from_secs(5),writer.service.reached_gate.notified()) => reached?,
        _ = &mut planning => panic!("skipped the published head"),
    }
    for n in 2..=3 {
        add_capture(&store, n)?;
        build(&writer, &store, RowsPolicy::default()).await?;
        publish(&writer).await?;
    }
    drop(gate);
    let plan = timeout(Duration::from_secs(5), planning).await??;
    let work = plan.assign(reader.id())?.remove(&writer.id()).unwrap();
    for n in 4..=12 {
        add_capture(&store, n)?;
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
    settings(&reader, r#"{"roles":[]}"#)?;
    settings(&writer, r#"{"roles":["compute:sql"]}"#)?;
    for peer in [&writer, &reader] {
        peer.service
            .routes([(directory.id(), directory.service.endpoint.addr())].into())?;
    }
    add_capture(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    directory
        .service
        .lose_acceptance
        .store(true, Ordering::Relaxed);
    assert!(publish(&writer).await.is_err());
    let addr = directory.id().into();
    let (roots, suggestions) = tokio::try_join!(
        writer.service.ask(addr, Request::Routes),
        writer
            .service
            .ask(directory.id().into(), Request::RecommendV1(INDEX.into()))
    )?;
    assert!(matches!(roots, Reply::Routes(_)));
    assert!(matches!(suggestions, Reply::Recommendations(_)));
    assert_eq!(
        directory.service.requests.sessions.available_permits(),
        routes::MAX_ROOTS - 1
    );
    assert_eq!(collect(start(&reader, SQL).await?).await?.0.len(), 1);
    let mut db = permanent::start(&directory)?;
    db.append("1p1", [Ok([42; 32])])?;
    fails(
        &reader,
        "SELECT count(*) FROM captures",
        "missing SQL view for crawl",
    )
    .await;
    idle(&writer).await?;
    writer.router.shutdown().await?;
    timeout(
        Duration::from_secs(10),
        fails(&reader, SQL, "incomplete SQL coverage"),
    )
    .await?;
    Ok(())
}

async fn readers(writer: &Peer, net: &Network, lookup: &MemoryLookup) -> Result<(Peer, Peer)> {
    let reader = Peer::new(net, lookup).await;
    let replica = Peer::new(net, lookup).await;
    settings(writer, "{}")?;
    settings(&reader, r#"{"roles":[]}"#)?;
    settings(&replica, r#"{"roles":["storage:archive"]}"#)?;
    for peer in [&reader, &replica] {
        peer.service
            .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    }
    Ok((reader, replica))
}

async fn replicate(writer: &Peer, replica: &Peer, count: usize) -> Result<()> {
    let contributions = [
        writer.contribution(&[INDEX]),
        replica.contribution(&[ARCHIVE]),
    ]
    .into();
    assert_eq!(
        writer.service.maintain(&contributions, 0).await?.protected,
        count as u64
    );
    assert_eq!(replica.replicas()?, count);
    Ok(())
}

async fn blocked(replica: &Peer, segment: Segment) -> Result<()> {
    let error = replica
        .service
        .check_segment(segment, &owc_logs::Logs::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("another builder"), "{error:#}");
    assert!(catchup::pending(replica.dir.path())?);
    Ok(())
}

fn damage_checkpoint(peer: &Peer, segment: Segment) -> Result<PathBuf> {
    let path = segment.checkpoint(peer.dir.path(), PARSER_VERSION);
    disk::save(&path, &"broken")?;
    assert!(catchup::pending(peer.dir.path()).is_err());
    Ok(path)
}

#[tokio::test]
async fn a_pending_replica_check_does_not_change_verified_sql_for_this_or_another_site()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    let (reader, replica) = readers(&writer, &net, &lookup).await?;
    let part = Part::whole_site("example.org");
    let record = CaptureRecord::new("https://example.org/", 1, "1p1");
    let saved = store.with_store(|s| s.record_response(&part, record, None, None))?;
    permanent::start(&writer)?.append("1p1", [Ok(saved.capture_id)])?;
    let sql = "SELECT capture_id FROM captures WHERE site='example.org'";
    let expected = [vec![Value::Text(owc_store::hex(&saved.capture_id))]];
    let status = QueryStatus::Shared(CaptureCoverage {
        ready: 1,
        archived: 1,
        ..Default::default()
    });
    let logs = owc_logs::Logs::default();
    for n in 1..=2 {
        if n == 2 {
            add_capture(&store, n)?;
        }
        let segment = Segment::parse(&store.with_store(|s| s.seal())?.unwrap()).unwrap();
        build(&writer, &store, RowsPolicy::default()).await?;
        if n == 1 {
            assert_eq!(
                start(&writer, sql).await?.status,
                QueryStatus::Local(Some(true))
            );
            let file = damage_checkpoint(&writer, segment)?;
            assert_eq!(start(&writer, sql).await?.status, QueryStatus::Local(None));
            fs::remove_file(file)?;
        }
        publish(&writer).await?;
        replicate(&writer, &replica, n).await?;
        assert!(writer.service.check_segment(segment, &logs).await?.complete);
        blocked(&replica, segment).await?;
        let site = || Selection::Site("example.org".into());
        assert!(replica.service.parsed(site(), false).await?.incomplete);
        for peer in [&reader, &replica] {
            let run = start(peer, sql).await?;
            assert_eq!(run.status, status);
            assert_eq!(collect(run).await?.0, expected);
        }
        assert!(catchup::pending(replica.dir.path())?);
        writer.service.builds.lock().unwrap().clear();
        let checked = replica.service.check_segment(segment, &logs).await?;
        assert!(checked.complete && checked.confirmed == 1 && checked.accepted == 0);
        assert!(!catchup::pending(replica.dir.path())?);
        assert!(!replica.service.parsed(site(), false).await?.incomplete);
        if n == 2 {
            damage_checkpoint(&replica, segment)?;
            assert!(replica.service.parsed(site(), false).await?.incomplete);
            let run = start(&replica, sql).await?;
            assert_eq!(run.status, status);
            assert_eq!(collect(run).await?.0, expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn only_the_ready_prefix_counts_even_when_progress_lags_and_the_query_matches_nothing()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    let (reader, replica) = readers(&writer, &net, &lookup).await?;
    let mut db = permanent::start(&writer)?;
    let part = Part::whole_site("example.org");
    let mut captures = Vec::new();
    for n in 1..=100 {
        let mut record = CaptureRecord::new(&format!("https://example.org/{n}"), n, "1p1");
        record.format = Some("html".into());
        record.http_status = Some(200);
        let body = format!("<h1>Heading {n}</h1>");
        let capture = store
            .with_store(|s| s.prepare(record, Some(body.as_bytes()), Some(body.as_bytes())))?;
        store.with_store(|s| s.receive("example.org", &capture))?;
        captures.push(capture);
    }
    let segment = Segment::parse(&store.with_store(|s| s.seal())?.unwrap()).unwrap();
    db.append("1p1", captures.iter().map(|v| Ok(v.id())))?;
    for capture in &captures[..97] {
        store.with_store(|s| s.keep_rows(&part, capture))?;
    }
    build(&writer, &store, RowsPolicy::default()).await?;
    store.with_store(|s| s.keep_rows(&part, &captures[97]))?;
    publish(&writer).await?;
    assert_eq!(db.record("1p1")?.unwrap().0.indexed, 0);
    let (_, view) = owc_store::ReadView::open(writer.dir.path(), part, None)?;
    let err = view
        .ready_files(&store.readers().enter(), std::time::Instant::now())
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    let headings = "SELECT c.capture_id, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.site='example.org' AND d.name='h1' ORDER BY c.observed_at";
    let expected = captures[..97]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            vec![
                Value::Text(owc_store::hex(&v.id())),
                Value::Text(format!("Heading {}", i + 1)),
            ]
        })
        .collect::<Vec<_>>();
    let status = QueryStatus::Shared(CaptureCoverage {
        ready: 97,
        archived: 100,
        ..Default::default()
    });
    replicate(&writer, &replica, 1).await?;
    writer
        .service
        .claim_build(writer.id(), PARSER_VERSION, segment.hash)?;
    blocked(&replica, segment).await?;
    let held = writer
        .service
        .sql
        .inputs
        .try_acquire_many(sql::COVERAGE_BYTES as u32)?;
    fails(&reader, headings, "refused the coverage check").await;
    drop(held);
    writer
        .service
        .oversized_sketch
        .store(true, Ordering::Relaxed);
    fails(&reader, headings, "oversized difference sketch").await;
    writer.service.short_reply.store(true, Ordering::Relaxed);
    fails(&reader, headings, "unknown capture coverage").await;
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
        for peer in [&reader, &replica] {
            let run = timeout(Duration::from_secs(10), start(peer, &sql)).await??;
            assert_eq!(run.status, status);
            assert_eq!(collect(run).await?.0, rows);
        }
    }
    assert!(catchup::pending(replica.dir.path())?);
    let builder = RowsBuilder::start(
        writer.dir.path().into(),
        owc_parse::ParseProgram::new(writer.dir.path().join("missing-parser"), Default::default()),
        store.readers().clone(),
        |_| (),
    );
    timeout(Duration::from_secs(5), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(store.readers().check_rows().is_err());
    fails(
        &reader,
        &format!("{headings} LIMIT 0"),
        "incomplete SQL coverage",
    )
    .await;
    drop(builder);
    build(&writer, &store, RowsPolicy::default()).await?;
    let raw = rusqlite::Connection::open(writer.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute(
        "UPDATE members SET capture=? WHERE ordinal=99",
        [[42u8; 32]],
    )?;
    fails(&reader, headings, "damaged crawl membership").await;
    raw.execute("DELETE FROM members WHERE ordinal=99", [])?;
    fails(&reader, headings, "missing crawl membership").await;
    raw.execute(
        "INSERT INTO members SELECT number,99,?,0 FROM records WHERE crawl='1p1'",
        [captures[99].id()],
    )?;
    db.start(
        &owc_crawl::file::CrawlFile {
            id: "2p2".into(),
            pattern: "https://example.org/*".into(),
            from: None,
            limit: 1,
            state: owc_crawl::file::State::Running,
        },
        writer.id(),
        writer.service.fleets.own.binding,
    )?;
    db.append("2p2", [Ok(captures[0].id())])?;
    fails(&reader, headings, "conflicting crawl membership").await;
    idle(&writer).await
}

#[tokio::test]
async fn cancelling_plans_releases_the_holders_limited_reservations() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let store = attach(&writer)?;
    settings(&reader, r#"{"roles":[]}"#)?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    add_capture(&store, 1)?;
    build(&writer, &store, RowsPolicy::default()).await?;
    publish(&writer).await?;
    let mut plans = Vec::new();
    for _ in 0..routes::CONTACTS {
        let plan = reader
            .service
            .coverage(Selection::All, reader.service.roots(), parsed::Scope::Sql)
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
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let a = attach(&first)?;
    let b = attach(&second)?;
    settings(&reader, r#"{"roles":[]}"#)?;
    settings(&second, r#"{"roles":["compute:sql"]}"#)?;
    for peer in [&reader, &second] {
        peer.service
            .routes([(first.id(), first.service.endpoint.addr())].into())?;
    }
    let mut db = permanent::start(&first)?;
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
        .coverage(
            Selection::Site(site.into()),
            roots.clone(),
            parsed::Scope::Sql,
        )
        .await?;
    assert_eq!(plan.plan.views.len(), 2);
    let sql = "SELECT count(*) FROM captures WHERE site='example.org'";
    db.append("1p1", [Ok([42; 32])])?;
    fails(&reader, sql, "no verified SQL snapshot").await;
    let missing = (0..254u32).map(|n| Ok(*blake3::hash(&n.to_le_bytes()).as_bytes()));
    db.append(
        "1p1",
        [Ok(left.id())]
            .into_iter()
            .chain(missing)
            .chain([Ok(right.id())]),
    )?;
    let held = second
        .service
        .sql
        .inputs
        .try_acquire_many(sql::COVERAGE_BYTES as u32)?;
    fails(&reader, sql, "refused the coverage check").await;
    drop(held);
    let busy = second.service.sql.workers.try_acquire_many(2)?;
    let err = reader
        .service
        .cover_records(
            Some(site),
            &plan,
            &roots,
            &mut Default::default(),
            &mut (1 << 20),
            false,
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
    let run = timeout(Duration::from_secs(10), start(&reader, sql)).await??;
    assert_eq!(
        run.status,
        QueryStatus::Shared(CaptureCoverage {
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
    let mixed = "SELECT count(*) FROM captures JOIN crawls USING(crawl) WHERE site='example.org'";
    for archived in [257, 257, 258] {
        if archived == 258 {
            db.append("1p1", [Ok([55; 32])])?;
        }
        let run = start(&reader, mixed).await?;
        assert_eq!(
            run.status,
            QueryStatus::Shared(CaptureCoverage {
                ready: 2,
                archived,
                ..Default::default()
            })
        );
        assert_eq!(collect(run).await?.0, [vec![Value::Integer(2)]]);
        for peer in [&first, &second] {
            idle(peer).await?;
            assert_eq!(
                peer.service.sql.scans.load(Ordering::Relaxed),
                if archived == 257 { 2 } else { 3 }
            );
            assert_eq!(peer.service.sql.crawl_scans(), 1);
        }
    }
    b.with_store(|s| s.keep_rows(&part, &left))?;
    build(&second, &b, RowsPolicy::default()).await?;
    publish(&second).await?;
    fails(&reader, sql, "duplicate SQL input").await;
    Ok(())
}
