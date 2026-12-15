use super::*;
use crate::query_cases::{FETCHES, QUESTIONS, UNSEALED, record};
use owc_crawl::{
    file::{CrawlFile, State},
    index::{Index, Phase},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_questions_match_local_answers_with_split_url_histories() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let stores = [attach(&first)?, attach(&second)?];
    for (n, fetch) in FETCHES.iter().chain([&UNSEALED]).enumerate() {
        stores[n % 2].with_store(|store| record(store, fetch));
    }
    for peer in [&first, &second, &reader] {
        settings(peer, r#"{"roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    for (peer, store) in [&first, &second].into_iter().zip(&stores) {
        build(peer, store, RowsPolicy::default()).await?;
        publish(peer).await?;
    }
    let mut explore = include_str!("explore.sql").to_owned();
    for page in ["product", "table.csv"] {
        let sql = format!("SELECT capture_id FROM pages WHERE url = 'https://example.com/{page}'");
        let ids = reference(&[&first, &second], &sql).await?;
        let Some(Value::Text(id)) = ids.first().and_then(|row| row.first()) else {
            panic!("missing capture ID for {page}")
        };
        explore = explore.replace(&format!("'{page}'"), &format!("'{id}'"));
    }
    let extra = [
        "SELECT a.url FROM captures a JOIN captures b ON a.url=b.url ORDER BY a.url",
        "SELECT url FROM captures WHERE observed_at = (SELECT max(observed_at) FROM captures)",
        "SELECT url FROM captures UNION ALL SELECT url FROM captures",
        "SELECT a.url, b.url FROM captures a JOIN captures b ON a.crawl=b.crawl WHERE a.site='example.com' AND b.site='example.org'",
        "SELECT count(*) FROM datafusion.public.captures",
        "SELECT (SELECT count(*) FROM captures) AS captures, (SELECT count(*) FROM documents) AS documents",
        "SELECT sum(n) FROM (SELECT count(*) AS n FROM captures) counts",
        "WITH history AS (SELECT url AS capture_id, observed_at FROM captures) SELECT a.observed_at, b.observed_at FROM history a JOIN history b USING (capture_id)",
        "SELECT count(*) FROM captures WHERE byte_length > (SELECT avg(byte_length) FROM captures)",
    ];
    let saved = QUESTIONS.iter().chain(&extra).copied();
    let reads = explore.trim().split_terminator(';').map(str::trim);
    for (i, sql) in saved.chain(reads).enumerate() {
        if i == QUESTIONS.len() {
            println!(
                "saved suite: {}",
                serde_json::to_string(&reader.service.sql_status())?
            );
        }
        println!("{sql}");
        let run = start(&reader, sql).await?;
        let answer = local_answer(&[&first, &second], sql).await?;
        assert_eq!(run.answer.columns, answer.columns, "{sql}");
        let (found, _) = collect(run).await?;
        let local = rows(answer).await;
        if i >= QUESTIONS.len() + extra.len() {
            assert!(!local.is_empty(), "{sql}");
        }
        if sql.contains("ORDER BY") {
            assert_eq!(found, local, "{sql}");
        } else {
            assert_eq!(sorted(found), sorted(local), "{sql}");
        }
    }
    let repeated = ["SELECT url FROM captures"; 33].join(" UNION ALL ");
    let before = first.service.sql.plans.lock().unwrap().len();
    fails(&reader, &repeated, "SQL input stream limit").await;
    assert_eq!(first.service.sql.plans.lock().unwrap().len(), before);
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    Ok(())
}

fn crawl(id: &str, site: &str) -> CrawlFile {
    CrawlFile {
        id: id.into(),
        pattern: format!("https://{site}/*"),
        from: None,
        limit: 100,
        state: State::Running,
    }
}

fn book(
    store: &CrawlStore,
    site: &str,
    crawl: &str,
    n: i64,
    title: Option<&str>,
) -> Result<[u8; 32]> {
    let mut record = CaptureRecord::new(&format!("https://{site}/again"), n, crawl);
    let body = title.map(|title| {
        record.http_status = Some(200);
        record.format = Some("html".into());
        let mut bytes = vec![0; 128 << 10];
        blake3::Hasher::new()
            .update(&n.to_le_bytes())
            .finalize_xof()
            .fill(&mut bytes);
        for b in &mut bytes {
            *b = b'a' + *b % 26;
        }
        bytes.extend_from_slice(title.as_bytes());
        bytes
    });
    Ok(store
        .with_store(|s| {
            s.record_response(
                &Part::whole_site(site),
                record,
                body.as_deref(),
                body.as_deref(),
            )
        })?
        .capture_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn text_stays_with_the_captures_in_either_join_order_and_summaries_match_coverage()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let replica = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let a = attach(&first)?;
    let b = attach(&second)?;
    let _copy = attach(&replica)?;
    let c = attach(&other)?;
    for peer in [&first, &second, &reader, &replica, &other] {
        settings(peer, r#"{"roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    let site = "books.test";
    let captures = [
        book(&a, site, "1p1", 1, Some("silver lighthouse"))?,
        book(&b, site, "1p1", 2, Some("silver lighthouse"))?,
        book(&a, site, "2p2", 3, Some("silver lighthouse, rare edition"))?,
        book(&b, site, "2p2", 4, Some("Silver Lighthouse"))?,
        book(&b, site, "2p2", 5, None)?,
        book(&c, "music.test", "3p3", 6, Some("silver lighthouse"))?,
    ];
    seal(&first, &a, 1, u64::MAX).await?;
    for p in [&first, &replica] {
        settings(p, r#"{"roles":["compute:sql","storage:index"]}"#)?;
    }
    assert_eq!(
        first
            .service
            .maintain_parts(&[replica.contribution(ROLES)].into(), 0)
            .await?
            .protected,
        1
    );
    build(&second, &b, RowsPolicy::default()).await?;
    build(&other, &c, RowsPolicy::default()).await?;
    for p in [&first, &second, &replica, &other] {
        publish(p).await?;
    }
    let mut db = Index::open(index.dir.path())?;
    let binding = index.service.fleets.own.binding;
    db.start(&crawl("1p1", site), index.id(), binding)?;
    db.append("1p1", captures[..2].iter().copied().map(Ok))?;
    db.confirmed("1p1", &captures[..2])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let query = "SELECT c.capture_id, c.url, c.crawl, r.status FROM captures c JOIN documents d USING (capture_id) JOIN crawls r USING (crawl) WHERE c.site = 'books.test' AND d.text LIKE '%silver lighthouse%'";
    let no_rows = format!("{query} LIMIT 0");
    for sql in [query, &no_rows] {
        fails(&reader, sql, "missing required crawl summary").await;
    }
    db.start(&crawl("2p2", site), index.id(), binding)?;
    db.append(
        "2p2",
        captures[2..5].iter().copied().chain([[42; 32]]).map(Ok),
    )?;
    db.start(&crawl("3p3", "music.test"), index.id(), binding)?;
    db.append("3p3", [Ok(captures[5])])?;
    let peer = &reader.service;
    let mut pinned = peer
        .coverage(
            owc_control::parsed::Selection::All,
            peer.roots(),
            parsed::Scope::Sql,
        )
        .await?;
    let all = CaptureCoverage {
        ready: 6,
        archived: 7,
        ..Default::default()
    };
    assert_eq!(pinned.captures, Some(all));
    let shared = pinned
        .plan
        .views
        .iter_mut()
        .find(|v| v.available.contains(&replica.id().to_string()))
        .unwrap();
    assert_eq!(shared.available.len(), 2);
    shared
        .available
        .sort_by_key(|id| *id != first.id().to_string());
    let records = peer
        .catalogue(
            None,
            None,
            &peer.roots(),
            &mut Default::default(),
            &mut (1 << 20),
        )
        .await?;
    let check = || async { peer.compare(&records, &pinned, &mut (4 << 20)).await };
    let busy = first.service.sql.workers.try_acquire_many(2)?;
    assert_eq!(check().await?, Some(all));
    drop(busy);
    peer.unreachable.lock().unwrap().insert(first.id());
    assert_eq!(check().await?, Some(all));
    peer.unreachable.lock().unwrap().insert(replica.id());
    assert!(check().await.is_err());
    peer.unreachable.lock().unwrap().clear();
    pinned.fingerprints.clear();
    peer.verified_crawls.lock().unwrap().clear();
    let exact = peer
        .cover_records(
            None,
            &pinned,
            &peer.roots(),
            &mut Default::default(),
            &mut (1 << 20),
            false,
        )
        .await?;
    assert_eq!(exact.0, all);
    drop(pinned);
    let summaries = db.summaries()?;
    let mut files = vec![];
    for peer in [&first, &second, &other] {
        files.extend(owc_store::snapshot(peer.dir.path())?);
    }
    let limits = QueryLimits::of_this_machine().unwrap();
    let coverage = QueryStatus::Shared(CaptureCoverage {
        ready: 5,
        archived: 6,
        ..Default::default()
    });
    for from in [
        "captures c JOIN documents d USING (capture_id) JOIN crawls r USING (crawl)",
        "crawls r JOIN captures c USING (crawl) JOIN documents d USING (capture_id)",
        "documents d JOIN captures c USING (capture_id) JOIN crawls r USING (crawl)",
    ] {
        let base = format!(
            "FROM {from} WHERE c.site = 'books.test' AND d.text LIKE '%silver lighthouse%'"
        );
        let list = format!("SELECT c.capture_id, c.url, c.crawl, r.status {base}");
        for (sql, n) in [
            (list.clone(), 3),
            (
                format!("SELECT r.status, count(*) {base} GROUP BY r.status"),
                2,
            ),
            (format!("{list} ORDER BY c.capture_id LIMIT 2 OFFSET 1"), 2),
            (list.replace("silver lighthouse", "rare edition"), 1),
            (
                list.replace("LIKE '%silver lighthouse%'", "ILIKE '%sil_er%house%'"),
                4,
            ),
            (list.replace("silver lighthouse", "absent title"), 0),
            (format!("{list} AND r.status = 'crawling'"), 1),
        ] {
            println!("{sql}");
            let local = owc_query::ask_with_crawls(
                files.clone(),
                &summaries,
                &sql,
                limits,
                tokio::time::Instant::now() + limits.time,
                Readers::new().enter(),
            )
            .await
            .map_err(anyhow::Error::msg)?;
            let run = start(&reader, &sql).await?;
            if sql == list {
                println!("requester: {}", run.answer.cost.display());
            }
            assert_eq!(run.answer.columns, local.columns, "{sql}");
            let expected = rows(local).await;
            assert_eq!(expected.len(), n);
            assert_eq!(run.status, coverage);
            assert_eq!(run.workers().len(), 2);
            assert!(!run.workers().contains(&other.id()));
            let (found, bytes) = collect(run).await?;
            if sql.contains("ORDER BY") {
                assert_eq!(found, expected);
            } else {
                assert_eq!(sorted(found), sorted(expected));
            }
            assert!(bytes < 32 << 10, "{bytes} bytes");
        }
    }
    let sql = "SELECT capture_id FROM documents WHERE text LIKE '%silver lighthouse%'";
    let (ids, bytes) = collect(start(&reader, sql).await?).await?;
    assert_eq!(ids.len(), 4);
    assert!(bytes < 32 << 10);
    let count =
        "SELECT count(*) FROM captures c JOIN crawls r USING (crawl) WHERE c.site = 'books.test'";
    assert_eq!(
        collect(start(&reader, count).await?).await?.0,
        [vec![Value::Integer(5)]]
    );
    let nullable = "SELECT c.capture_id, r.finished_at FROM captures c LEFT JOIN documents d USING (capture_id) JOIN crawls r USING (crawl) WHERE d.capture_id IS NULL AND r.finished_at IS NULL";
    assert_eq!(
        collect(start(&reader, nullable).await?).await?.0,
        [vec![Value::Text(owc_store::hex(&captures[4])), Value::Null]]
    );
    for sql in [no_rows, format!("{query} AND FALSE")] {
        let run = start(&reader, &sql).await?;
        assert_eq!(run.status, coverage);
        assert!(collect(run).await?.0.is_empty());
    }
    let mixed = start(&second, query).await?;
    assert_eq!(mixed.workers().len(), 1);
    assert_eq!(mixed.status, coverage);
    assert_eq!(
        sorted(collect(mixed).await?.0),
        sorted(collect(start(&reader, query).await?).await?.0)
    );
    let stats = reader.service.sql_status();
    assert!(stats.iter().any(|s| s.outcome == "success"
        && s.operations.as_ref().is_some_and(|operations| {
            [
                "holder_capture_join",
                "holder_like",
                "coordinator_join",
                "coordinator_crawls",
            ]
            .iter()
            .all(|op| operations.contains_key(*op))
        })));
    let operation_count = |name: &str| {
        reader
            .service
            .sql_status()
            .iter()
            .filter_map(|s| s.operations.as_ref()?.get(name))
            .sum::<u64>()
    };
    let likes = operation_count("holder_like");
    let filters = operation_count("coordinator_filter");
    let unshipped = query.replace("silver lighthouse", &"x".repeat(4096));
    assert!(
        collect(start(&reader, &unshipped).await?)
            .await?
            .0
            .is_empty()
    );
    assert_eq!(operation_count("holder_like"), likes);
    assert!(operation_count("coordinator_filter") > filters);
    book(&b, site, "4p4", 7, None)?;
    build(&second, &b, RowsPolicy::default()).await?;
    publish(&second).await?;
    fails(&reader, query, "missing required crawl summary").await;
    let mut conflict = Index::open(reader.dir.path())?;
    conflict.start(
        &crawl("1p1", site),
        reader.id(),
        reader.service.fleets.own.binding,
    )?;
    fails(&reader, query, "incomplete crawl directory").await;
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    for peer in [&reader, &first, &replica, &second] {
        if peer.id() != reader.id() {
            idle(peer).await?;
        }
        let stats = serde_json::to_string(&peer.service.sql_status())?;
        println!("{stats}");
        for private in [
            site,
            "rare edition",
            "silver",
            "SELECT",
            "1p1",
            &owc_store::hex(&captures[0]),
            &first.id().to_string(),
            &reader.id().to_string(),
        ] {
            assert!(!stats.contains(private));
        }
    }
    Ok(())
}

fn read_as_root_or_touch_wal(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let ctime = |m: &fs::Metadata| (m.ctime(), m.ctime_nsec());
    let wal = path.with_extension("sqlite-wal");
    let before = wal.metadata()?;
    #[cfg(target_os = "linux")]
    if std::process::Command::new("unshare")
        .args(["-Ur", "true"])
        .output()
        .is_ok_and(|out| out.status.success())
    {
        let contents = fs::read(&wal)?;
        let status = std::process::Command::new("unshare")
            .args([
                "-Ur",
                "python3",
                "-I",
                "-c",
                "import os, pathlib, sqlite3, sys
assert os.geteuid() == 0
uri = pathlib.Path(sys.argv[1]).as_uri() + '?mode=ro'
with sqlite3.connect(uri, uri=True) as db:
    assert db.execute('SELECT count(*) FROM records').fetchone() == (1,)",
            ])
            .arg(path)
            .status()?;
        assert!(status.success());
        assert_eq!(fs::read(&wal)?, contents);
        let after = wal.metadata()?;
        assert_eq!(after.modified()?, before.modified()?);
        if ctime(&after) != ctime(&before) {
            println!("UID 0 read changed WAL metadata but not the contents");
            return Ok(());
        }
    }
    println!("Simulating a WAL metadata change without changing its permissions");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while ctime(&wal.metadata()?) == ctime(&before) {
        assert!(
            std::time::Instant::now() < deadline,
            "WAL ctime did not change"
        );
        fs::set_permissions(&wal, before.permissions())?;
        std::thread::yield_now();
    }
    Ok(())
}

#[tokio::test]
async fn a_read_on_a_holder_does_not_repeat_verified_coverage() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let spare = Peer::new(&net, &lookup).await;
    let a = attach(&first)?;
    let b = attach(&second)?;
    settings(&reader, r#"{"roles":[]}"#)?;
    let roots = [&first, &second].map(|p| (p.id(), p.service.endpoint.addr()));
    for p in [&first, &second, &reader] {
        p.service.routes(roots.clone().into())?;
    }
    let site = "books.test";
    let mut writers = Vec::new();
    for (holder, store, id) in [(&first, &a, "1p1"), (&second, &b, "2p2")] {
        let mut db = Index::open(holder.dir.path())?;
        db.start(
            &crawl(id, site),
            holder.id(),
            holder.service.fleets.own.binding,
        )?;
        let capture = book(store, site, id, 1, None)?;
        db.append(id, [Ok(capture)])?;
        db.confirmed(id, &[capture])?;
        db.phase(id, Phase::Finished, None, None)?;
        writers.push(db);
        build(holder, store, RowsPolicy::default()).await?;
        publish(holder).await?;
    }
    first
        .service
        .maintain_records(&[spare.contribution(&[INDEX])].into(), 1, true)
        .await?;
    assert!(spare.service.signed_record("1p1")?.is_some());
    reader
        .service
        .routes([(spare.id(), spare.service.endpoint.addr())].into())?;
    let sql = "SELECT count(*) FROM captures WHERE site='books.test'";
    let count = async |extra| -> Result<()> {
        let run = start(&reader, sql).await?;
        assert_eq!(
            run.status,
            QueryStatus::Shared(CaptureCoverage {
                ready: 2,
                archived: 2,
                ready_outside: extra,
                pending_outside: 0
            })
        );
        assert_eq!(
            collect(run).await?.0,
            [vec![Value::Integer(2 + extra as i64)]]
        );
        Ok(())
    };
    count(0).await?;
    idle(&second).await?;
    let busy = second.service.sql.workers.try_acquire_many(2)?;
    assert!(matches!(
        second
            .service
            .record_scope(Some(site.into()), vec![], None, None)
            .await?,
        Reply::Busy
    ));
    drop(busy);
    second.service.short_reply.store(true, Ordering::Relaxed);
    let dir = second.dir.path();
    assert_eq!(Index::read(dir)?.unwrap().summaries()?.len(), 1);
    count(0).await?;
    let path = dir.join(owc_crawl::index::DATABASE);
    read_as_root_or_touch_wal(&path)?;
    count(0).await?;
    book(&b, site, "2p2", 2, None)?;
    build(&second, &b, RowsPolicy::default()).await?;
    publish(&second).await?;
    fails(&reader, sql, "unknown capture coverage").await;
    count(1).await?;
    let db = rusqlite::Connection::open(path)?;
    db.execute_batch(
        "PRAGMA wal_autocheckpoint=0;
         UPDATE records SET evidence=zeroblob(8388608);",
    )?;
    count(1).await?;
    second.service.short_reply.store(true, Ordering::Relaxed);
    fails(&reader, sql, "unknown capture coverage").await;
    db.execute_batch("PRAGMA wal_checkpoint(PASSIVE)")?;
    writers[1].start(
        &crawl("3p3", "other.test"),
        second.id(),
        second.service.fleets.own.binding,
    )?;
    count(1).await?;
    second.service.short_reply.store(true, Ordering::Relaxed);
    count(1).await?;
    assert!(second.service.short_reply.swap(false, Ordering::Relaxed));
    db.execute("DELETE FROM members", [])?;
    fails(&reader, sql, "missing crawl membership").await;
    Ok(())
}
