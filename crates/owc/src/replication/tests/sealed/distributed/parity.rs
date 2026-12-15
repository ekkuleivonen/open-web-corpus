use super::*;
use crate::query_cases::{FETCHES, QUESTIONS, UNSEALED, record};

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
        settings(peer, r#"{"offered_roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    for (peer, store) in [&first, &second].into_iter().zip(&stores) {
        build(peer, store, RowsPolicy::default()).await?;
        publish(peer).await?;
    }
    let extra = [
        "SELECT a.url FROM captures a JOIN captures b ON a.url=b.url ORDER BY a.url",
        "SELECT url FROM captures WHERE observed_at = (SELECT max(observed_at) FROM captures)",
        "SELECT url FROM captures UNION ALL SELECT url FROM captures",
        "SELECT a.url, b.url FROM captures a JOIN captures b ON a.crawl=b.crawl WHERE a.site='example.com' AND b.site='example.org'",
        "SELECT count(*) FROM datafusion.public.captures",
        "SELECT count(*) FROM captures WHERE byte_length > (SELECT avg(byte_length) FROM captures)",
    ];
    for &sql in QUESTIONS.iter().chain(&extra) {
        println!("{sql}");
        let run = start(&reader, sql).await?;
        let (found, _) = collect(run).await?;
        let local = reference(&[&first, &second], sql).await?;
        if sql.contains("ORDER BY") {
            assert_eq!(found, local, "{sql}");
        } else {
            assert_eq!(sorted(found), sorted(local), "{sql}");
        }
    }
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    println!("{:?}", reader.service.sql_status());
    Ok(())
}

use owc_crawl::{
    file::{CrawlFile, State},
    index::{Index, Phase},
};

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
async fn text_stays_with_the_visits_in_either_join_order_and_summaries_match_coverage() -> Result<()>
{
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
        settings(peer, r#"{"offered_roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    let site = "books.test";
    let visits = [
        book(&a, site, "1p1", 1, Some("silver lighthouse"))?,
        book(&b, site, "1p1", 2, Some("silver lighthouse"))?,
        book(&a, site, "2p2", 3, Some("silver lighthouse, rare edition"))?,
        book(&b, site, "2p2", 4, Some("Silver Lighthouse"))?,
        book(&b, site, "2p2", 5, None)?,
        book(&c, "music.test", "3p3", 6, Some("silver lighthouse"))?,
    ];
    seal(&first, &a, 1, u64::MAX).await?;
    for p in [&first, &replica] {
        settings(p, r#"{"offered_roles":["compute:sql","storage:index"]}"#)?;
    }
    assert_eq!(
        first
            .service
            .maintain_parts(&[replica.offer(ROLES)].into(), 0)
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
    db.append("1p1", visits[..2].iter().copied().map(Ok))?;
    db.confirmed("1p1", &visits[..2])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let query = "SELECT c.capture_id, c.url, c.crawl, r.status FROM captures c JOIN documents d USING (capture_id) JOIN crawls r USING (crawl) WHERE c.site = 'books.test' AND d.text LIKE '%silver lighthouse%'";
    fails(&reader, query, "missing required crawl summary").await;
    db.start(&crawl("2p2", site), index.id(), binding)?;
    db.append(
        "2p2",
        visits[2..5].iter().copied().chain([[42; 32]]).map(Ok),
    )?;
    db.start(&crawl("3p3", "music.test"), index.id(), binding)?;
    db.append("3p3", [Ok(visits[5])])?;
    let summaries = db.summaries()?;
    let mut files = vec![];
    for peer in [&first, &second, &other] {
        files.extend(owc_store::snapshot(peer.dir.path())?);
    }
    let limits = QueryLimits::of_this_machine().unwrap();
    let coverage = QueryStatus::Shared(VisitCoverage {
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
            let expected = rows(local).await;
            assert_eq!(expected.len(), n);
            let run = start(&reader, &sql).await?;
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
        [vec![Value::Text(owc_store::hex(&visits[4])), Value::Null]]
    );
    let no_rows = format!("{query} LIMIT 0");
    assert!(collect(start(&reader, &no_rows).await?).await?.0.is_empty());
    let mut conflict = Index::open(reader.dir.path())?;
    conflict.start(
        &crawl("1p1", site),
        reader.id(),
        reader.service.fleets.own.binding,
    )?;
    fails(&reader, query, "incomplete").await;
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    for peer in [&reader, &first, &replica, &second] {
        if peer.id() != reader.id() {
            idle(peer).await?;
        }
        println!("{:?}", peer.service.sql_status());
    }
    Ok(())
}
