use super::*;
use owc_crawl::{
    file::{CrawlFile, State},
    index::{Index, Phase},
};

pub(super) fn start(peer: &Peer) -> Result<Index> {
    let mut db = Index::open(peer.dir.path())?;
    db.start(
        &CrawlFile {
            id: "1p1".into(),
            pattern: "https://example.org/*".into(),
            from: None,
            limit: 3000,
            state: State::Running,
        },
        peer.id(),
        peer.service.fleets.own.binding,
    )?;
    Ok(db)
}

#[tokio::test]
async fn only_a_verified_tail_of_at_most_one_batch_can_answer_for_the_earlier_crawl() -> Result<()>
{
    use records::Membership;
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let mut db = start(&peer)?;
    let id = |n: usize| Hash::new(n.to_le_bytes());
    db.append("1p1", [Ok(*id(0).as_bytes())])?;
    let pin = db.record("1p1")?.unwrap().0;
    let digest = Hash::from_bytes(pin.digest);
    let check = |digest, request| {
        peer.service
            .membership(pin.crawl.clone(), digest, pin.archived, request, true)
    };
    db.append("1p1", (1..=parsed::BATCH).map(|n| Ok(*id(n).as_bytes())))?;
    let candidates = Membership::Candidates(vec![id(0), id(1), id(parsed::BATCH)]);
    assert!(
        matches!(check(digest, candidates).await?, Reply::Membership(found) if found == [true, false, false])
    );
    assert!(
        matches!(check(digest, Membership::Check).await?, Reply::Fingerprint(value) if Some(*value.as_bytes()) == pin.fingerprint)
    );
    assert!(matches!(
        check(id(2), Membership::Check).await?,
        Reply::Stale
    ));
    db.append("1p1", [Ok(*id(parsed::BATCH + 1).as_bytes())])?;
    assert!(matches!(
        check(digest, Membership::Check).await?,
        Reply::Stale
    ));
    Ok(())
}

#[tokio::test]
async fn only_the_starter_upgrades_finished_membership_and_the_copy_checks_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    db.append("1p1", [Ok([1; 32])])?;
    db.confirmed("1p1", &[[1; 32]])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let mut old = db.record("1p1")?.unwrap().0;
    let expected = db.evidence(&old)?.unwrap();
    old.fingerprint = None;
    old.parser -= 1;
    let raw = rusqlite::Connection::open(a.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute("DELETE FROM fingerprints", [])?;
    raw.execute("UPDATE records SET summary=?", [serde_json::to_vec(&old)?])?;
    let signed = a.service.signed_record("1p1")?.unwrap();
    let keep = Session::KeepRecord(
        Box::new(signed.clone()),
        [(a.id(), a.service.statement(&signed, true))].into(),
    );
    assert!(matches!(
        a.service.exchange(b.id().into(), keep).await?,
        Reply::State(_)
    ));
    let copy = Index::read(b.dir.path())?.unwrap();
    assert_eq!(copy.record("1p1")?.unwrap().0, old);
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 1, true)
        .await?;
    let new = db.record("1p1")?.unwrap().0;
    assert!(new.succeeds(&old));
    assert_eq!(new.finished_at, old.finished_at);
    assert_eq!(new.parser, old.parser);
    assert_eq!(new.digest, old.digest);
    assert_eq!(copy.record("1p1")?.unwrap().0, new);
    assert_eq!(copy.evidence(&new)?, Some(expected));
    let mut downgrade = old;
    downgrade.updated_at = new.updated_at + 1;
    assert!(!downgrade.succeeds(&new));
    Ok(())
}

#[tokio::test]
async fn an_interrupted_or_old_revision_cannot_replace_a_confirmed_crawl() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    let contributions = [b.contribution(&[INDEX])].into();
    let old = a.service.signed_record("1p1")?.unwrap();
    let keep = |s: &crate::replication::records::Signed| {
        Session::KeepRecord(
            Box::new(s.clone()),
            [(a.id(), a.service.statement(s, true))].into(),
        )
    };
    fs::write(
        b.dir.path().join("contribution.json"),
        r#"{"disk_bytes":1}"#,
    )?;
    a.service.maintain_records(&contributions, 0, true).await?;
    assert!(b.service.signed_record("1p1")?.is_none());
    fs::remove_file(b.dir.path().join("contribution.json"))?;
    a.service.maintain_records(&contributions, 1, true).await?;
    assert_eq!(
        old.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    db.append(
        "1p1",
        (0..2500_u32).map(|n| Ok(*blake3::hash(&n.to_le_bytes()).as_bytes())),
    )?;
    let new = a.service.signed_record("1p1")?.unwrap();
    let mut forged = new.clone();
    forged.summary.fingerprint = Some([0; 32]);
    assert!(matches!(
        a.service.exchange(b.id().into(), keep(&forged)).await?,
        Reply::Refused
    ));
    let evidence = db.evidence(&new.summary)?.unwrap();
    assert!(
        db.append("1p1", [Ok([77; 32]), Err(rusqlite::Error::InvalidQuery)])
            .is_err()
    );
    assert_eq!(
        a.service.signed_record("1p1")?.unwrap().summary,
        new.summary
    );
    assert_eq!(db.evidence(&new.summary)?, Some(evidence.clone()));
    let (conn, mut reply) = a.service.begin(b.id().into(), &keep(&new)).await?;
    let (mut send, mut offset) = timeout(Duration::from_secs(5), conn.accept_bi()).await??;
    assert_eq!(offset.read_to_end(8).await?, 0u64.to_be_bytes());
    send.write_all(&[1; 320]).await?;
    send.finish()?;
    assert!(matches!(
        serde_json::from_slice(&reply.read_to_end(256).await?)?,
        Reply::Refused
    ));
    let b = b.restart(&net, &lookup).await;
    assert_eq!(
        old.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 2, true)
        .await?;
    assert_eq!(
        new.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    assert!(matches!(
        a.service.exchange(b.id().into(), keep(&old)).await?,
        Reply::Stale
    ));
    let mut forged = new.clone();
    forged.summary.phase = Phase::Capped;
    assert!(matches!(
        a.service.exchange(b.id().into(), keep(&forged)).await?,
        Reply::Refused
    ));
    assert_eq!(
        new.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    let copy = Index::read(b.dir.path())?.unwrap();
    copy.verify(&new.summary)?;
    assert_eq!(copy.evidence(&new.summary)?, Some(evidence));
    let wrong = rusqlite::Connection::open(b.dir.path().join(owc_crawl::index::DATABASE))?;
    wrong.execute("UPDATE members SET capture=? WHERE ordinal=0", [[0u8; 32]])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let changed = a.service.signed_record("1p1")?.unwrap();
    assert!(matches!(
        a.service.exchange(b.id().into(), keep(&changed)).await?,
        Reply::Refused
    ));
    assert_eq!(
        b.service.signed_record("1p1")?.unwrap().summary,
        new.summary
    );
    Ok(())
}

#[tokio::test]
async fn a_surviving_record_waits_for_a_confirmed_holder_not_a_missing_first_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    db.append("1p1", [Ok([123; 32])])?;
    let running = db.summaries()?.pop().unwrap();
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 0, true)
        .await?;
    let spare = [c.contribution(&[INDEX])].into();
    b.service.unreachable.lock().unwrap().insert(a.id());
    b.service.maintain_records(&spare, 1, true).await?;
    assert!(c.service.signed_record("1p1")?.is_none());
    let mut answer = b
        .service
        .sql(
            "SELECT status, archived, finished_at FROM crawls",
            &owc_store::Readers::new(),
            owc_query::QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(answer.status, owc_control::QueryStatus::Summaries(true));
    use owc_query::Value::{Integer, Null, Text};
    assert_eq!(
        answer.next_rows().await.unwrap().unwrap(),
        [vec![Text("crawling".into()), Integer(1), Null]]
    );
    assert!(answer.next_rows().await.unwrap().is_none());
    answer.finish(&Ok(()));
    drop(db);
    let contributions = [a.contribution(&[INDEX]), c.contribution(&[INDEX])].into();
    b.service.refresh(&contributions).await?;
    b.service
        .maintain_records(&contributions, 86400, true)
        .await?;
    assert!(b.service.reliable.lock().unwrap().contains(&a.id()));
    assert!(c.service.signed_record("1p1")?.is_none());
    b.service.unreachable.lock().unwrap().insert(a.id());
    b.service.maintain_records(&spare, 86401, true).await?;
    let b = b.restart(&net, &lookup).await;
    b.service.unreachable.lock().unwrap().insert(a.id());
    b.service.maintain_records(&spare, 172800, true).await?;
    assert!(c.service.signed_record("1p1")?.is_none());
    b.service.maintain_records(&spare, 172801, true).await?;
    assert_eq!(c.service.signed_record("1p1")?.unwrap().summary, running);
    assert!(owc_crawl::file::CrawlFile::all(c.dir.path())?.is_empty());
    assert!(!c.dir.path().join("crawls").exists());
    Ok(())
}

#[tokio::test]
async fn an_extra_parsed_capture_does_not_cover_a_missing_one_on_another_peer() -> Result<()> {
    use owc_control::parsed::Selection;
    use owc_store::{CaptureRecord, Part, Readers, Store};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    fs::write(
        reader.dir.path().join("contribution.json"),
        r#"{"roles":[]}"#,
    )?;
    reader
        .service
        .routes([(a.id(), a.service.endpoint.addr())].into())?;
    let store = Store::open(a.dir.path())?;
    let mut db = start(&a)?;
    let part = Part::whole_site("example.org");
    let capture = |time| {
        store.prepare(
            CaptureRecord::new("https://example.org/", time, "1p1"),
            None,
            None,
        )
    };
    let (first, extra, missing) = (capture(1)?, capture(2)?, capture(3)?);
    db.append("1p1", [Ok(first.id()), Ok(missing.id())])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let build = || {
        owc_store::build_missing_rows(
            a.dir.path(),
            &owc_parse::ParseProgram::new("unused", Default::default()),
            &AtomicBool::new(false),
        )
    };
    let site = Selection::Site("example.org".into());
    drop(store);
    let store = a.attach()?;
    store.with_store(|s| s.keep_rows(&part, &first))?;
    store.with_store(|s| s.keep_rows(&part, &extra))?;
    build()?;
    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = Readers::new();
    let empty = "SELECT count(*) FROM captures WHERE http_status=404";
    for incomplete in [true, false] {
        if !incomplete {
            store.with_store(|s| s.keep_rows(&part, &missing))?;
            build()?;
        }
        a.service
            .maintain_records(&Default::default(), 0, true)
            .await?;
        let s = db.record("1p1")?.unwrap().0;
        assert_eq!(s.indexed, if incomplete { 1 } else { 2 });
        assert!(a.service.traffic.lock().unwrap().is_empty());
        let mut answer = owc_query::ask(a.dir.path(), empty, limits, &readers)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(answer.rows_pending, incomplete);
        assert_eq!(
            answer.next_rows().await.unwrap().unwrap(),
            [vec![owc_query::Value::Integer(0)]]
        );
        let plan = a.service.parsed(site.clone(), false).await?;
        assert_eq!(plan.incomplete, incomplete, "{plan:?}");
        a.service
            .publish_parsed(&mut parsed::Publications::default())
            .await?;
        let plan = reader.service.parsed(site.clone(), false).await?;
        assert_eq!(plan.incomplete, incomplete, "{plan:?}");
        assert_eq!(plan.views[0].parsed, if incomplete { 2 } else { 3 });
        let mut result = reader
            .service
            .sql(empty, &readers, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(
            result.status,
            owc_control::QueryStatus::Shared(owc_control::CaptureCoverage {
                ready: if incomplete { 1 } else { 2 },
                archived: 2,
                ready_outside: 1,
                pending_outside: 0,
            })
        );
        assert_eq!(
            result.next_rows().await.unwrap().unwrap(),
            [vec![owc_query::Value::Integer(0)]]
        );
        assert!(result.next_rows().await.unwrap().is_none());
        result.finish(&Ok(()));
    }
    let copy = Peer::new(&net, &lookup).await;
    a.service
        .maintain_records(&[copy.contribution(&[INDEX])].into(), 1, true)
        .await?;
    reader
        .service
        .routes([(copy.id(), copy.service.endpoint.addr())].into())?;
    a.service
        .routes([(copy.id(), copy.service.endpoint.addr())].into())?;
    a.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    a.service.short_reply.store(true, Ordering::Relaxed);
    assert!(reader.service.parsed(site.clone(), false).await?.incomplete);
    assert!(!a.service.short_reply.load(Ordering::Relaxed));
    assert!(!reader.service.parsed(site.clone(), false).await?.incomplete);
    let raw = rusqlite::Connection::open(a.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute("UPDATE members SET capture=? WHERE ordinal=1", [extra.id()])?;
    let damaged = owc_query::ask(a.dir.path(), empty, limits, &readers)
        .await
        .err()
        .unwrap();
    assert!(damaged.contains("damaged crawl membership"), "{damaged}");
    let mut summary = owc_query::ask(
        a.dir.path(),
        "SELECT archived FROM crawls",
        limits,
        &readers,
    )
    .await
    .map_err(anyhow::Error::msg)?;
    assert_eq!(
        summary.next_rows().await.unwrap().unwrap(),
        [vec![owc_query::Value::Integer(2)]]
    );
    Ok(())
}

#[tokio::test]
async fn recent_summaries_are_bounded_even_on_a_peer_with_more_than_one_frame_of_history()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    reader
        .service
        .routes([(a.id(), a.service.endpoint.addr())].into())?;
    let mut db = start(&a)?;
    for i in 2..=600 {
        db.start(
            &CrawlFile {
                id: format!("{i:x}p1"),
                pattern: "https://example.org/*".into(),
                from: None,
                limit: i,
                state: State::Running,
            },
            a.id(),
            a.service.fleets.own.binding,
        )?;
    }
    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = owc_store::Readers::new();
    let count = "SELECT count(*) FROM crawls";
    let mut remote = reader
        .service
        .sql(count, &readers, limits)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        remote.next_rows().await.unwrap().unwrap(),
        [vec![owc_query::Value::Integer(600)]]
    );
    assert!(remote.next_rows().await.unwrap().is_none());
    remote.finish(&Ok(()));
    planning::traffic(&reader);
    let query = "SELECT crawl, capture_limit FROM crawls ORDER BY started_at DESC LIMIT 10";
    assert_eq!(owc_query::recent_limit(query).await, Some(10));
    let mut answer = reader
        .service
        .sql(
            query,
            &owc_store::Readers::new(),
            owc_query::QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let rows = answer.next_rows().await.unwrap().unwrap();
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[9][1], owc_query::Value::Integer(591));
    assert!(planning::traffic(&reader).1 < 16000);
    assert_eq!(
        owc_query::recent_limit(
            "SELECT * FROM crawls WHERE archived > 0 ORDER BY started_at DESC LIMIT 10"
        )
        .await,
        None
    );
    Ok(())
}

#[tokio::test]
async fn changing_progress_neither_resets_grace_nor_spreads_the_queue_to_spares() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    let mut peers = Vec::new();
    for _ in 0..3 {
        peers.push(Peer::new(&net, &lookup).await);
    }
    let contributions = peers.iter().map(|p| p.contribution(&[INDEX])).collect();
    a.service.maintain_records(&contributions, 0, false).await?;
    let copies = || {
        peers
            .iter()
            .filter(|p| p.service.signed_record("1p1").unwrap().is_some())
            .collect::<Vec<_>>()
    };
    assert_eq!(copies().len(), 1);
    let holder = copies()[0];
    let spare = peers
        .iter()
        .filter(|p| p.id() != holder.id())
        .map(|p| p.contribution(&[INDEX]))
        .collect();
    a.service.unreachable.lock().unwrap().insert(holder.id());
    db.append("1p1", [Ok([1; 32])])?;
    a.service.maintain_records(&spare, 1, false).await?;
    db.phase("1p1", Phase::Finished, None, None)?;
    a.service.maintain_records(&spare, 86400, false).await?;
    assert_eq!(copies().len(), 1);
    a.service.maintain_records(&spare, 86401, true).await?;
    assert_eq!(copies().len(), 2);
    let replacement = copies()
        .into_iter()
        .find(|p| p.id() != holder.id())
        .unwrap();
    assert_eq!(
        replacement.service.signed_record("1p1")?.unwrap().summary,
        db.summaries()?[0]
    );
    for p in &peers {
        assert!(!p.dir.path().join("crawls").exists());
    }
    Ok(())
}

#[tokio::test]
async fn a_new_parser_rechecks_open_progress_and_can_protect_historical_results() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    db.append("1p1", [Ok([1; 32]), Ok([2; 32])])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    db.confirmed("1p1", &[[1; 32]])?;
    let mut old = db.record("1p1")?.unwrap().0;
    let membership = db.evidence(&old)?.unwrap();
    old.parser -= 1;
    let raw = rusqlite::Connection::open(a.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute("UPDATE records SET summary=?", [serde_json::to_vec(&old)?])?;
    let signed = a.service.signed_record("1p1")?.unwrap();
    let request = Session::KeepRecord(
        Box::new(signed.clone()),
        [(a.id(), a.service.statement(&signed, true))].into(),
    );
    assert!(matches!(a.service.exchange(b.id().into(),request).await?,Reply::State(s) if s.stored));
    let copy = rusqlite::Connection::open(b.dir.path().join(owc_crawl::index::DATABASE))?;
    assert_eq!(
        copy.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))?,
        "wal"
    );
    let contributions = [b.contribution(&[INDEX])].into();
    a.service.maintain_records(&contributions, 1, true).await?;
    let current = b.service.signed_record("1p1")?.unwrap().summary;
    assert!(current.succeeds(&old));
    assert_eq!(db.evidence(&current)?, Some(membership));
    assert_eq!(
        (current.parser, current.indexed, current.status()),
        (owc_parse::PARSER_VERSION, 0, "indexing")
    );
    db.confirmed("1p1", &[[2; 32]])?;
    assert_eq!(db.record("1p1")?.unwrap().0.status(), "indexing");
    db.confirmed("1p1", &[[1; 32]])?;
    a.service.maintain_records(&contributions, 2, true).await?;
    assert_eq!(
        b.service.signed_record("1p1")?.unwrap().summary.status(),
        "completed"
    );
    Ok(())
}

#[tokio::test]
async fn local_summary_sql_does_not_depend_on_network_budgets_or_a_working_queue() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    db.phase("1p1", Phase::Finished, None, None)?;
    let raw = rusqlite::Connection::open(a.dir.path().join(owc_crawl::index::DATABASE))?;
    raw.execute_batch("WITH RECURSIVE batch(n) AS (VALUES (2) UNION ALL SELECT n+1 FROM batch WHERE n<5000)
        INSERT INTO records(crawl,summary,site,started) SELECT printf('%xp1',n), CAST(json_set(CAST(summary AS TEXT),'$.crawl',printf('%xp1',n),'$.started_at',n) AS BLOB), site, n FROM records,batch WHERE crawl='1p1'")?;
    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    use owc_query::Value::{Integer, Text};
    let readers = owc_store::Readers::new();
    for (sql, value) in [
        ("SELECT count(*) FROM crawls", Integer(5000)),
        (
            "SELECT status FROM crawls WHERE crawl='1p1'",
            Text("completed".into()),
        ),
        (
            "SELECT crawl FROM crawls ORDER BY started_at DESC LIMIT 10",
            Text("1388p1".into()),
        ),
    ] {
        let mut answer = a
            .service
            .sql(sql, &readers, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(answer.next_rows().await.unwrap().unwrap()[0], [value]);
        answer.finish(&Ok(()));
    }
    assert!(planning::traffic(&a).0.is_empty());
    Ok(())
}

#[tokio::test]
async fn conflicting_starters_and_forks_do_not_hide_unrelated_crawls() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    let _other = start(&b)?;
    db.start(
        &CrawlFile {
            id: "2p1".into(),
            pattern: "example.com/*".into(),
            from: None,
            limit: 2,
            state: State::Running,
        },
        a.id(),
        a.service.fleets.own.binding,
    )?;
    let reader = Peer::new(&net, &lookup).await;
    reader.service.routes(
        [
            (a.id(), a.service.endpoint.addr()),
            (b.id(), b.service.endpoint.addr()),
        ]
        .into(),
    )?;
    let query = "SELECT crawl FROM crawls";
    let raw = rusqlite::Connection::open(b.dir.path().join(owc_crawl::index::DATABASE))?;
    db.append("1p1", [Ok([1; 32])])?;
    for fork in [false, true] {
        if fork {
            let mut conflicting = db.record("1p1")?.unwrap().0;
            conflicting.archived = 0;
            conflicting.digest = [0; 32];
            conflicting.fingerprint = None;
            conflicting.updated_at += 1;
            let signature = a.service.endpoint.secret_key().sign(
                &crate::replication::records::Signed::message(a.service.secret, &conflicting)?,
            );
            raw.execute(
                "UPDATE records SET summary=?,signature=?",
                rusqlite::params![
                    serde_json::to_vec(&conflicting)?,
                    serde_json::to_vec(&signature)?
                ],
            )?;
        }
        let mut answer = reader
            .service
            .sql(
                query,
                &owc_store::Readers::new(),
                owc_query::QueryLimits::of_this_machine().unwrap(),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(answer.status, owc_control::QueryStatus::Summaries(true));
        assert_eq!(
            answer.next_rows().await.unwrap().unwrap(),
            [vec![owc_query::Value::Text("2p1".into())]]
        );
        assert!(answer.next_rows().await.unwrap().is_none());
        answer.finish(&Ok(()));
    }
    Ok(())
}

#[tokio::test]
async fn a_busy_holder_queues_an_update_instead_of_spreading_a_third_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let spare = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 0, true)
        .await?;
    db.append("1p1", [Ok([1; 32])])?;
    let lock = b.service.record_write.lock().await;
    let contributions = [b.contribution(&[INDEX]), spare.contribution(&[INDEX])].into();
    let maintain = a.service.maintain_records(&contributions, 1, true);
    tokio::pin!(maintain);
    tokio::select! {
        result = &mut maintain => panic!("skipped a busy holder: {result:?}"),
        _ = b.service.reached_gate.notified() => (),
    }
    drop(lock);
    maintain.await?;
    assert_eq!(b.service.signed_record("1p1")?.unwrap().summary.archived, 1);
    assert!(spare.service.signed_record("1p1")?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_reader_checks_five_hundred_crawls_at_the_pinned_holder_without_copying_history()
-> Result<()> {
    use owc_store::{CaptureRecord, Part, Readers};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    fs::write(
        reader.dir.path().join("contribution.json"),
        r#"{"roles":[]}"#,
    )?;
    let store = writer.attach()?;
    let mut db = Index::open(writer.dir.path())?;
    let starter = Peer::new(&net, &lookup).await;
    let mut remote = Index::open(starter.dir.path())?;
    let part = Part::whole_site("example.org");
    for i in 1..=500 {
        let file = CrawlFile {
            id: format!("{i:x}p1"),
            pattern: "https://example.org/*".into(),
            from: None,
            limit: 1,
            state: State::Running,
        };
        let (db, peer) = if i == 1 {
            (&mut remote, &starter)
        } else {
            (&mut db, &writer)
        };
        db.start(&file, peer.id(), peer.service.fleets.own.binding)?;
        let capture = store.with_store(|s| {
            let capture = s.prepare(
                CaptureRecord::new("https://example.org/", i, &file.id),
                None,
                None,
            )?;
            s.keep_rows(&part, &capture)?;
            Ok::<_, std::io::Error>(capture.id())
        })?;
        db.append(&file.id, [Ok(capture)])?;
        db.phase(&file.id, Phase::Finished, None, None)?;
        db.confirmed(&file.id, &[capture])?;
    }
    starter
        .service
        .maintain_records(&[writer.contribution(&[INDEX])].into(), 0, true)
        .await?;
    assert!(writer.dir.path().join(records::DIRECTORY).exists());
    owc_store::build_missing_rows(
        writer.dir.path(),
        &owc_parse::ParseProgram::new("unused", Default::default()),
        &AtomicBool::new(false),
    )?;
    writer
        .service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    reader
        .service
        .routes([(writer.id(), writer.service.endpoint.addr())].into())?;
    let sql = "SELECT count(*) FROM captures WHERE site='example.org'";
    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = Readers::new();
    for _ in 0..2 {
        let mut answer = reader
            .service
            .sql(sql, &readers, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(
            answer.next_rows().await.unwrap().unwrap(),
            [vec![owc_query::Value::Integer(500)]]
        );
        assert!(answer.next_rows().await.unwrap().is_none());
        answer.finish(&Ok(()));
        let (peers, bytes) = planning::traffic(&reader);
        println!("500 crawls: {} directory and coverage bytes", bytes);
        assert_eq!(peers.len(), 1);
        assert!(bytes < 32000, "{bytes} bytes");
    }
    let broken = rusqlite::Connection::open(writer.dir.path().join(owc_crawl::index::DATABASE))?;
    let (mut summary, _) = db.record("2p1")?.unwrap();
    let original = serde_json::to_vec(&summary)?;
    summary.indexed = summary.archived + 1;
    let update = "UPDATE records SET summary=? WHERE crawl='2p1'";
    broken.execute(update, [serde_json::to_vec(&summary)?])?;
    assert!(reader.service.sql(sql, &readers, limits).await.is_err());
    broken.execute(update, [original])?;
    broken.execute("UPDATE members SET capture=? WHERE number=1", [[8; 32]])?;
    assert!(
        reader
            .service
            .sql(sql, &readers, limits)
            .await
            .err()
            .unwrap()
            .contains("incomplete SQL coverage")
    );
    Ok(())
}

#[tokio::test]
async fn a_superseded_copy_cannot_repair_from_old_membership_after_restart() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let spare = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 0, true)
        .await?;
    db.append("1p1", [Ok([1; 32])])?;
    b.service
        .maintain_records(&[a.contribution(&[INDEX])].into(), 1, true)
        .await?;
    let b = b.restart(&net, &lookup).await;
    b.service.unreachable.lock().unwrap().insert(a.id());
    let contributions = [spare.contribution(&[INDEX])].into();
    b.service.maintain_records(&contributions, 2, true).await?;
    b.service
        .maintain_records(&contributions, 86402, true)
        .await?;
    assert!(spare.service.signed_record("1p1")?.is_none());
    assert!(planning::traffic(&b).0.is_empty());
    a.service
        .maintain_records(&[b.contribution(&[INDEX])].into(), 86403, true)
        .await?;
    assert_eq!(b.service.signed_record("1p1")?.unwrap().summary.archived, 1);
    Ok(())
}

#[tokio::test]
async fn a_long_list_of_missing_captures_yields_and_checks_its_tail_next_time() -> Result<()> {
    use owc_store::{CaptureRecord, Part};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    let store = a.attach()?;
    let capture = store.with_store(|s| {
        let v = s.prepare(
            CaptureRecord::new("https://example.org/", 1, "1p1"),
            None,
            None,
        )?;
        s.keep_rows(&Part::whole_site("example.org"), &v)?;
        Ok::<_, std::io::Error>(v.id())
    })?;
    owc_store::build_missing_rows(
        a.dir.path(),
        &owc_parse::ParseProgram::new("unused", Default::default()),
        &AtomicBool::new(false),
    )?;
    db.append(
        "1p1",
        (0..1024u32)
            .map(|n| Ok(*blake3::hash(&n.to_le_bytes()).as_bytes()))
            .chain([Ok(capture)]),
    )?;
    for indexed in [0, 1] {
        a.service
            .maintain_records(&Default::default(), 0, false)
            .await?;
        assert_eq!(db.record("1p1")?.unwrap().0.indexed, indexed);
    }
    Ok(())
}

#[tokio::test]
async fn a_crawl_growing_between_membership_batches_does_not_change_the_signed_prefix() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let starter = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let mut db = start(&starter)?;
    let count = parsed::BATCH as u64 + 1;
    db.append(
        "1p1",
        (0..count).map(|n| Ok(*blake3::hash(&n.to_be_bytes()).as_bytes())),
    )?;
    let head = starter.service.signed_record("1p1")?.unwrap().summary;
    let read = |from| {
        reader.service.ask(
            starter.id().into(),
            Request::ReadMembers(
                head.crawl.clone(),
                Hash::from_bytes(head.digest),
                head.archived,
                from,
            ),
        )
    };
    let Reply::Members(mut ids) = read(0).await? else {
        panic!()
    };
    assert_eq!(ids.len(), parsed::BATCH);
    db.append("1p1", [Ok([42; 32])])?;
    let Reply::Members(tail) = read(ids.len() as u64).await? else {
        panic!()
    };
    assert_eq!(tail.len(), 1);
    ids.extend(tail);
    let digest = ids.into_iter().fold([0; 32], |digest, id| {
        owc_crawl::index::extend(digest, *id.as_bytes())
    });
    assert_eq!(digest, head.digest);
    Ok(())
}

#[tokio::test]
async fn removing_the_starter_does_not_change_crawl_or_visit_attribution() -> Result<()> {
    use owc_query::{QueryLimits, Value::Text};
    use owc_store::{CaptureRecord, Part, Readers, Store};
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&network, &lookup).await;
    let vps = laptop.in_fleet(&network, &lookup).await?;
    let alice = Peer::new(&network, &lookup).await;
    let mine = laptop.service.fleets.own.binding.fleet_id;
    let hers = alice.service.fleets.own.binding.fleet_id;
    assert_ne!(mine, hers);
    let capture = Store::open(alice.dir.path())?.prepare(
        CaptureRecord::new("https://example.org/", 1, "1p1"),
        None,
        None,
    )?;
    let mut db = start(&laptop)?;
    db.append("1p1", [Ok(capture.id())])?;
    db.phase("1p1", Phase::Finished, None, None)?;
    db.confirmed("1p1", &[capture.id()])?;
    laptop
        .service
        .maintain_records(&[vps.contribution(&[INDEX])].into(), 0, true)
        .await?;
    Store::open(vps.dir.path())?.keep_rows(&Part::whole_site("example.org"), &capture)?;
    owc_store::build_missing_rows(
        vps.dir.path(),
        &owc_parse::ParseProgram::new("unused", Default::default()),
        &AtomicBool::new(false),
    )?;
    laptop.router.shutdown().await?;
    alice.router.shutdown().await?;
    vps.service.fleets.remove(laptop.id())?;
    let vps = vps.restart(&network, &lookup).await;
    assert!(vps.service.fleets.removed(laptop.id()));
    let mut answer = owc_query::ask(
        vps.dir.path(),
        "SELECT s.peer, s.fleet_id, c.peer, c.fleet_id FROM crawls s JOIN captures c USING (crawl)",
        QueryLimits::of_this_machine().unwrap(),
        &Readers::new(),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    assert_eq!(
        answer.next_rows().await.unwrap().unwrap(),
        [vec![
            Text(laptop.id().to_string()),
            Text(mine.to_string()),
            Text(alice.id().to_string()),
            Text(hers.to_string())
        ]]
    );
    Ok(())
}
