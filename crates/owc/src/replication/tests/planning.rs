use super::*;
use owc_control::parsed::{Point, Selection};
use owc_store::{CaptureRecord, Part, Readers, RowsBuilder, Store};
use parsed::{Operation, Publications, Update};
use rusqlite::Connection;

const TERMS: &str = "https://example.com/terms";

fn address(peer: &Peer) -> (EndpointId, EndpointAddr) {
    (peer.id(), peer.service.endpoint.addr())
}

fn limits(peer: &Peer, json: &str) {
    fs::write(peer.dir.path().join("contribution.json"), json).unwrap();
}

fn holder(peer: &Peer, indexes: &Servers) -> Result<Store> {
    limits(peer, r#"{"roles":["compute:sql"]}"#);
    peer.service.routes(indexes.clone())?;
    Ok(Store::open(peer.dir.path())?)
}

fn keep(store: &mut Store, url: &str, number: usize) -> Result<[u8; 32]> {
    let mut record = CaptureRecord::new(url, 7, "crawl-1");
    record.http_status = Some(200);
    let text = format!("<h2>{number}</h2>");
    Ok(store
        .record_response(
            &Part::whole_site("example.com"),
            record,
            Some(text.as_bytes()),
            Some(text.as_bytes()),
        )?
        .capture_id)
}

async fn build(peer: &Peer, threshold: u64) -> Result<()> {
    let builder = RowsBuilder::start_with(
        peer.dir.path().into(),
        owc_parse::ParseProgram::new("unused", Default::default()),
        Readers::new(),
        owc_store::RowsPolicy {
            split_bytes: threshold,
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    timeout(Duration::from_secs(10), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

pub(super) fn traffic(peer: &Peer) -> (BTreeSet<EndpointId>, usize) {
    let messages = std::mem::take(&mut *peer.service.traffic.lock().unwrap());
    (
        messages.iter().map(|m| m.0).collect(),
        messages.iter().map(|m| m.1).sum(),
    )
}

#[tokio::test]
async fn parsed_replicas_give_choices_but_overlapping_captures_are_distinct_work() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let backup = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    limits(
        &reader,
        r#"{"roles":[],"disk_bytes":0,"memory_bytes":65536}"#,
    );
    let roots = Servers::from([address(&index), address(&backup)]);
    for peer in [&index, &backup] {
        limits(peer, r#"{"roles":["storage:index"]}"#);
        peer.service.routes(roots.clone())?;
    }
    reader.service.routes([address(&index)].into())?;
    let mut first = holder(&a, &roots)?;
    let mut record = CaptureRecord::new(TERMS, 7, "crawl-1");
    record.http_status = Some(200);
    let text = b"<h2>1</h2>";
    let capture = first.prepare(record, Some(text), Some(text))?;
    let id = first
        .keep_rows(&Part::whole_site("example.com"), &capture)?
        .capture_id;
    build(&a, 1).await?;
    for area in ["parts", "index"] {
        copy_fixture(&a.dir.path().join(area), &b.dir.path().join(area))?;
    }
    drop(holder(&b, &roots)?);
    let copy = b.attach()?;
    limits(&b, r#"{"roles":["compute:sql","storage:index"]}"#);
    let fresh = first.prepare(CaptureRecord::new(TERMS, 8, "crawl-2"), None, None)?;
    let job = capture::Live::new(&fresh);
    assert!(matches!(
        a.service
            .deliver(
                b.id().into(),
                &fresh,
                Some(live::Delivery {
                    job: job.with_indexes(&[index.service.endpoint.addr()]),
                    source: live::Source::Fetcher(&owc_logs::Logs::default())
                })
            )
            .await,
        owc_crawl::archival::WriteResult::Failed(_)
    ));
    assert!(!copy.is_broken());
    limits(&b, r#"{"roles":["compute:sql"]}"#);
    let mut second = holder(&other, &roots)?;
    let another = keep(&mut second, TERMS, 2)?;
    assert_ne!(id, another);
    build(&other, 1).await?;
    for peer in [&a, &b, &other] {
        peer.service
            .publish_parsed(&mut Publications::default())
            .await?;
    }
    let url = Selection::Url(TERMS.into());
    let plan = reader.service.parsed(url.clone(), false).await?;
    assert!(!plan.incomplete, "{plan:?}");
    assert_eq!(plan.indexes.len(), 2);
    assert_eq!(plan.views.len(), 2);
    let mut copies = Vec::new();
    let mut captures = BTreeSet::new();
    for view in &plan.views {
        assert_eq!(view.holders, view.available);
        copies.push(view.available.len());
        assert_eq!(view.parts.len(), 1);
        assert_eq!(view.parts[0].captures, 1);
        captures.insert(view.parts[0].first.capture.unwrap().1);
    }
    copies.sort();
    assert_eq!(copies, [1, 2]);
    assert_eq!(captures, [id, another].into());
    let (asked, bytes) = traffic(&reader);
    assert_eq!(
        asked,
        [index.id(), backup.id(), a.id(), b.id(), other.id()].into()
    );
    println!(
        "URL: {} peers, {bytes} metadata bytes, {} and {} index bytes",
        asked.len(),
        index.service.used(),
        backup.service.used()
    );
    for p in [&reader, &index, &backup] {
        for area in ["parts", "index/parsed", "archive", "replicas"] {
            assert!(!p.dir.path().join(area).exists());
        }
    }
    assert!(!reader.dir.path().join(parsed::DATABASE).exists());
    let writers = reader
        .service
        .writer_heads("example.com", reader.service.roots(), true)
        .await?
        .writers(&reader.service, TERMS)
        .await?;
    assert_eq!(
        writers
            .into_iter()
            .map(|(_, addr)| addr.id)
            .collect::<BTreeSet<_>>(),
        [a.id(), other.id()].into()
    );
    limits(&reader, r#"{"roles":[],"memory_bytes":1024}"#);
    let capped = reader.service.parsed(url.clone(), false).await?;
    assert!(capped.incomplete && capped.limited && capped.views.is_empty());
    limits(&reader, r#"{"roles":[]}"#);
    limits(&a, r#"{"roles":[]}"#);
    let surviving = reader.service.parsed(url.clone(), false).await?;
    assert!(!surviving.incomplete);
    let shared = surviving
        .views
        .iter()
        .find(|v| v.holders.len() == 2)
        .unwrap();
    assert_eq!(shared.available, [b.id().to_string()]);
    let keys =
        [id, another, [0; 32]].map(|id| owc_store::ParsedKey::new(TERMS, Some((7, id))).unwrap());
    let answers = reader
        .service
        .writer_heads("example.com", reader.service.roots(), true)
        .await?
        .coverage(
            &reader.service,
            "example.com",
            &keys,
            &[Hash::new([]); 3],
            &mut Default::default(),
        )
        .await?;
    assert!(answers[0].ready && answers[1].ready);
    assert!(!answers[2].ready && answers[2].unresolved.is_none());
    assert_eq!(answers[2].writers.len(), 2);
    reader
        .service
        .unreachable
        .lock()
        .unwrap()
        .insert(backup.id());
    let partial = reader.service.parsed(url.clone(), false).await?;
    assert!(partial.incomplete);
    assert_eq!(partial.indexes, [index.id().to_string()]);
    reader
        .service
        .unreachable
        .lock()
        .unwrap()
        .remove(&backup.id());
    copy.with_store(|s| keep(s, TERMS, 3))?;
    build(&b, 1).await?;
    b.service
        .publish_parsed(&mut Publications::default())
        .await?;
    let diverged = reader.service.parsed(url.clone(), false).await?;
    assert!(diverged.incomplete);
    let original = diverged
        .views
        .iter()
        .find(|v| v.source == shared.source)
        .unwrap();
    assert_eq!(original.holders, [a.id().to_string()]);
    assert_eq!(original.parts, shared.parts);
    assert_eq!(original.version, shared.version);
    other.router.shutdown().await?;
    let unavailable = reader.service.parsed(url, false).await?;
    assert!(unavailable.incomplete);
    let sole = unavailable
        .views
        .iter()
        .find(|v| v.holders == [other.id().to_string()])
        .unwrap();
    assert!(!sole.missing_branch && sole.available.is_empty());
    assert_eq!(sole.holders, [other.id().to_string()]);
    assert_eq!(sole.parts[0].first.capture.unwrap().1, another);
    Ok(())
}

fn copy_fixture(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for file in fs::read_dir(from)? {
        let file = file?;
        let dest = to.join(file.file_name());
        if file.file_type()?.is_dir() {
            copy_fixture(&file.path(), &dest)?;
        } else {
            fs::copy(file.path(), dest)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn parsed_heads_bind_live_pages_across_a_split_retry_and_index_restart() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let small = Peer::new(&net, &lookup).await;
    limits(&small, r#"{"roles":[]}"#);
    let roots = Servers::from([address(&index)]);
    small.service.routes(roots.clone())?;
    let mut store = holder(&writer, &roots)?;
    let mut ids = Vec::new();
    for n in 0..18 {
        ids.push(keep(&mut store, TERMS, n)?);
    }
    ids.sort();
    keep(&mut store, "https://example.org/terms", 20)?;
    let query = Selection::Site("example.com".into());
    let mut known = Publications::default();
    limits(&index, r#"{"disk_bytes":1}"#);
    assert!(writer.service.publish_parsed(&mut known).await.is_err());
    assert_eq!(index.service.used(), 0);
    assert!(small.service.parsed(query.clone(), false).await?.incomplete);
    limits(&index, r#"{"memory_bytes":1}"#);
    assert!(writer.service.publish_parsed(&mut known).await.is_err());
    limits(&index, r#"{"roles":["storage:index"]}"#);
    writer.service.publish_parsed(&mut known).await?;
    let lag = small.service.parsed(query.clone(), false).await?;
    assert!(lag.incomplete);
    assert_eq!((lag.views[0].parsed, lag.views[0].committed), (0, 19));
    assert!(!lag.views[0].missing_branch);
    for selection in [
        Selection::Site("example.org".into()),
        Selection::Url("https://example.org/terms".into()),
    ] {
        let neighbour = small.service.parsed(selection, false).await?;
        assert!(neighbour.incomplete);
        assert_eq!(neighbour.views, lag.views);
    }
    let point = |host| Point {
        url: format!("https://{host}/"),
        capture: None,
    };
    let unrelated = small
        .service
        .parsed(
            Selection::Range(point("a.example.net"), point("z.example.net")),
            false,
        )
        .await?;
    assert!(!unrelated.incomplete && unrelated.views.is_empty());
    for site in ["Example.com", "www.example.com"] {
        assert!(
            small
                .service
                .parsed(Selection::Site(site.into()), false)
                .await
                .is_err()
        );
    }
    build(&writer, u64::MAX).await?;
    assert!(owc_store::snapshot(writer.dir.path())?[0].archives[0].open());
    writer.service.publish_parsed(&mut known).await?;
    let parent = small.service.parsed(query.clone(), false).await?;
    let local = writer.service.parsed(query.clone(), true).await?;
    assert!(!parent.incomplete);
    assert_eq!(local.views, parent.views);
    assert_eq!(parent.views[0].parts.len(), 1);
    assert_eq!(parent.views[0].parts[0].captures, 19);
    let shared = small
        .service
        .parsed(Selection::Site("example.org".into()), false)
        .await?;
    assert_eq!(shared.views, parent.views);
    let across_hosts = small
        .service
        .parsed(Selection::Range(point("a.com"), point("z.org")), false)
        .await?;
    assert_eq!(across_hosts, parent);
    let Reply::ParsedHeads {
        mut claims,
        expired: _,
        damaged: false,
        limited: false,
    } = small
        .service
        .ask(
            index.id().into(),
            Request::ParsedV1(Box::new(Operation::Heads(query.clone()))),
        )
        .await?
    else {
        panic!()
    };
    let stale = Update::Head(Box::new(claims.pop().unwrap()));
    build(&writer, 1).await?;
    let before = small.service.parsed(query.clone(), false).await?;
    assert!(before.incomplete && before.views[0].available.is_empty());
    assert!(
        before.views[0]
            .reachable
            .as_ref()
            .unwrap()
            .contains(&writer.id().to_string())
    );
    writer.service.publish_parsed(&mut known).await?;
    writer
        .service
        .publish_parsed(&mut Publications::default())
        .await?;
    let index = index.restart(&net, &lookup).await;
    assert_eq!(
        index.service.used(),
        index.dir.path().join(parsed::DATABASE).metadata()?.len()
    );
    for p in [&writer, &small] {
        p.service.routes([address(&index)].into())?;
    }
    assert!(matches!(
        writer
            .service
            .ask(
                index.id().into(),
                Request::ParsedV1(Box::new(Operation::Put(stale)))
            )
            .await?,
        Reply::Refused
    ));
    let history = small
        .service
        .parsed(Selection::Url(TERMS.into()), false)
        .await?;
    assert!(!history.incomplete);
    assert_eq!(history.views.len(), 1);
    assert_eq!(
        history.views[0]
            .parts
            .iter()
            .map(|p| p.first.capture.unwrap().1)
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(parent.views[0].parts.len(), 1);
    assert_ne!(parent.views[0].version, history.views[0].version);
    let keys = ids
        .iter()
        .map(|id| owc_store::ParsedKey::new(TERMS, Some((7, *id))).unwrap())
        .collect::<Vec<_>>();
    let answers = small
        .service
        .writer_heads("example.com", small.service.roots(), true)
        .await?
        .coverage(
            &small.service,
            "example.com",
            &keys,
            &vec![Hash::new([]); keys.len()],
            &mut Default::default(),
        )
        .await?;
    assert!(answers.iter().all(|a| a.ready));
    let point = |i: usize| Point {
        url: TERMS.into(),
        capture: Some((7, ids[i])),
    };
    let first = Selection::Range(point(0), point(1));
    let empty = small
        .service
        .parsed(Selection::Url("https://example.com/a".into()), false)
        .await?;
    assert!(!empty.incomplete && empty.views.is_empty());
    let other = small
        .service
        .parsed(Selection::Site("com".into()), false)
        .await?;
    assert!(!other.incomplete && other.views.is_empty());
    let path = index.dir.path().join(parsed::DATABASE);
    let db = Connection::open(&path)?;
    let size: u64 = db.query_row("SELECT length(data) FROM entries WHERE level=-1", [], |r| {
        r.get(0)
    })?;
    limits(
        &small,
        &format!(r#"{{"roles":[],"memory_bytes":{}}}"#, size + 768),
    );
    let limited = small.service.parsed(query.clone(), false).await?;
    assert!(limited.limited && limited.incomplete && limited.views[0].limited);
    assert!(!limited.views[0].missing_branch);
    let first_leaf_budget: u64 = db.query_row(
        "SELECT SUM(length(data)) FROM entries WHERE position=0",
        [],
        |r| r.get(0),
    )?;
    limits(
        &small,
        &format!(
            r#"{{"roles":[],"memory_bytes":{}}}"#,
            first_leaf_budget + 768
        ),
    );
    let partial = small.service.parsed(query.clone(), false).await?;
    assert!(partial.incomplete && partial.limited && !partial.views[0].missing_branch);
    assert_eq!(partial.views[0].parts, history.views[0].parts[..16]);
    limits(&small, r#"{"roles":[]}"#);
    db.execute("UPDATE entries SET data = (SELECT data FROM entries WHERE level = 0 AND position = 0) WHERE level = 0 AND position = 1", [])?;
    let wrong = small
        .service
        .parsed(Selection::Range(point(16), point(17)), false)
        .await?;
    assert!(wrong.incomplete && wrong.views[0].missing_branch);
    assert_eq!(
        db.execute("DELETE FROM entries WHERE level = 0 AND position = 1", [])?,
        1
    );
    drop(db);
    let left = small.service.parsed(first, false).await?;
    assert!(!left.incomplete);
    assert_eq!(left.views[0].parts, history.views[0].parts[..2]);
    let broken = small.service.parsed(query.clone(), false).await?;
    assert!(broken.incomplete && broken.views[0].missing_branch);
    assert!(broken.views[0].parts.is_empty());
    assert_eq!(broken.views[0].available.len(), 1);
    let warc = store.seal()?.unwrap();
    let archive = fs::read(&warc)?;
    fs::remove_file(path)?;
    writer
        .service
        .publish_parsed(&mut Publications::default())
        .await?;
    assert_eq!(
        history,
        small
            .service
            .parsed(Selection::Url(TERMS.into()), false)
            .await?
    );
    assert_eq!(fs::read(&warc)?, archive);
    Ok(())
}

#[tokio::test]
async fn rebuilding_pieces_with_the_same_counts_can_replace_a_published_view() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let mut store = holder(&writer, &[address(&index)].into())?;
    for n in 1..=2 {
        keep(&mut store, TERMS, n)?;
        build(&writer, u64::MAX).await?;
    }
    let mut known = Publications::default();
    writer.service.publish_parsed(&mut known).await?;
    let query = Selection::Url(TERMS.into());
    let before = index.service.parsed(query.clone(), false).await?;
    assert!(!before.incomplete);
    let dir = writer.dir.path();
    let version = owc_parse::PARSER_VERSION;
    let inputs = || -> Result<_> {
        Ok(
            owc_store::published_part(dir, &Part::whole_site("example.com"), |_| true)?
                .unwrap()
                .inputs
                .unwrap(),
        )
    };
    let original = inputs()?;
    fs::remove_file(dir.join(format!("parts/-example.com/-/parsed-v{version}")))?;
    fs::remove_dir_all(dir.join(format!("index/parsed/-example.com/-/v{version}")))?;
    build(&writer, u64::MAX).await?;
    writer.service.publish_parsed(&mut known).await?;
    let after = index.service.parsed(query.clone(), false).await?;
    assert!(!after.incomplete);
    assert_eq!(after.views.len(), 1);
    let view = &after.views[0];
    assert_eq!(view.source, before.views[0].source);
    assert_ne!(view.version, before.views[0].version);
    assert_eq!(inputs()?, original);
    assert_eq!(view.parts.len(), 1);
    assert_eq!(view.parts[0].captures, 2);
    let backup = tempfile::tempdir()?;
    for area in ["parts", "index"] {
        copy_fixture(&dir.join(area), &backup.path().join(area))?;
    }
    keep(&mut store, TERMS, 3)?;
    build(&writer, u64::MAX).await?;
    let pinned = index.service.parsed(query.clone(), false).await?;
    assert_eq!(pinned, after);
    writer.service.publish_parsed(&mut known).await?;
    assert_eq!(
        index.service.parsed(query.clone(), false).await?.views[0].parsed,
        3
    );
    drop(store);
    for area in ["parts", "index"] {
        fs::remove_dir_all(dir.join(area))?;
        copy_fixture(&backup.path().join(area), &dir.join(area))?;
    }
    let writer = writer.restart(&net, &lookup).await;
    assert_eq!(
        writer.service.parsed(query.clone(), false).await?.views,
        after.views
    );
    writer
        .service
        .publish_parsed(&mut Publications::default())
        .await?;
    assert_eq!(index.service.parsed(query, false).await?, after);
    Ok(())
}

#[tokio::test]
async fn a_parsed_lookup_starts_at_one_contact_and_does_not_poll_a_hundred_indexes() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let small = Peer::new(&net, &lookup).await;
    limits(&small, r#"{"roles":[]}"#);
    let mut indexes = Vec::new();
    for _ in 0..100 {
        indexes.push(Peer::new(&net, &lookup).await);
    }
    let roots = indexes.iter().map(address).collect::<Servers>();
    indexes[0].service.routes(roots)?;
    let entry = Servers::from([address(&indexes[0])]);
    let mut store = holder(&writer, &entry)?;
    let id = keep(&mut store, TERMS, 1)?;
    build(&writer, 1).await?;
    small.service.routes(entry)?;
    writer
        .service
        .publish_parsed(&mut Publications::default())
        .await?;
    let plan = small
        .service
        .parsed(Selection::Url(TERMS.into()), false)
        .await?;
    assert!(!plan.incomplete, "{plan:?}");
    assert_eq!(plan.indexes.len(), INDEX_COPIES);
    assert_eq!(plan.views[0].parts[0].first.capture.unwrap().1, id);
    let (asked, bytes) = traffic(&small);
    println!(
        "100 index peers: {} peers contacted, {bytes} metadata bytes",
        asked.len()
    );
    assert!(asked.len() <= 2 + 2 * routes::FANOUT);
    drop(store);
    let _writer = writer.attach()?;
    let sql = "select count(*) from captures where site='example.com'";
    let caps = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = Readers::new();
    let mut run = small
        .service
        .sql(sql, &readers, caps)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(run.workers(), [writer.id()]);
    assert_eq!(
        run.next_rows().await.map_err(anyhow::Error::msg)?.unwrap(),
        [vec![owc_query::Value::Integer(1)]]
    );
    assert!(run.next_rows().await.map_err(anyhow::Error::msg)?.is_none());
    run.finish(&Ok(()));
    drop(run);
    let (asked, bytes) = traffic(&small);
    println!(
        "100 indexes, SQL: {} peers contacted, {bytes} metadata bytes",
        asked.len()
    );
    assert!(asked.len() <= 2 + 2 * routes::FANOUT);
    assert!(
        indexes
            .iter()
            .all(|p| p.service.sql.plans.lock().unwrap().is_empty())
    );
    limits(&small, r#"{"roles":[],"memory_bytes":1024}"#);
    let limited = small
        .service
        .parsed(Selection::Url(TERMS.into()), false)
        .await?;
    assert!(limited.limited && limited.incomplete && limited.views.is_empty());
    assert!(traffic(&small).1 <= 1024);
    assert!(
        small
            .service
            .sql(sql, &readers, caps)
            .await
            .err()
            .unwrap()
            .contains("limit")
    );
    assert!(traffic(&small).1 <= 1024);
    assert_eq!(small.service.book.lock().unwrap().len(), 1);
    assert!(indexes.iter().filter(|p| p.service.used() > 0).count() <= 2 * INDEX_COPIES);
    permanent::start(&indexes[0])?;
    let contributions = indexes[1..]
        .iter()
        .map(|p| p.contribution(&[INDEX]))
        .collect();
    indexes[0]
        .service
        .maintain_records(&contributions, 0, true)
        .await?;
    assert_eq!(
        indexes
            .iter()
            .filter(|p| p.dir.path().join(owc_crawl::index::DATABASE).exists())
            .count(),
        2
    );
    let recent = "SELECT crawl, started_at FROM crawls ORDER BY started_at DESC LIMIT 10";
    assert!(
        small
            .service
            .sql(recent, &readers, caps)
            .await
            .err()
            .unwrap()
            .contains("limit")
    );
    assert!(traffic(&small).1 <= 1024);
    limits(&small, r#"{"roles":[]}"#);
    let mut run = small
        .service
        .sql(recent, &readers, caps)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(run.status, owc_control::QueryStatus::Summaries(false));
    let rows = run.next_rows().await.unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], owc_query::Value::Text("1p1".into()));
    assert!(run.next_rows().await.unwrap().is_none());
    run.finish(&Ok(()));
    let (asked, bytes) = traffic(&small);
    println!(
        "100 indexes, crawl summaries: {} peers contacted, {bytes} metadata bytes",
        asked.len()
    );
    assert!(asked.len() <= 1 + 8 * routes::FANOUT);
    Ok(())
}

#[tokio::test]
async fn one_bad_manifest_does_not_stop_healthy_publications_or_force_idle_resends() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let mut store = holder(&writer, &[address(&index)].into())?;
    keep(&mut store, TERMS, 1)?;
    store.record_response(
        &Part::whole_site("bad.test"),
        CaptureRecord::new("https://bad.test/", 1, "crawl"),
        None,
        None,
    )?;
    build(&writer, u64::MAX).await?;
    drop(store);
    let attached = writer.attach()?;
    let empty = writer
        .service
        .parsed(Selection::Site("bad.test".into()), true)
        .await?;
    assert!(!empty.incomplete);
    assert_eq!(empty.views[0].parsed, 1);
    assert_eq!(empty.views[0].parts[0].bytes, 0);
    let bad = writer.dir.path().join(format!(
        "parts/-bad.test/-/parsed-v{}",
        owc_parse::PARSER_VERSION
    ));
    fs::write(&bad, b"broken")?;
    let mut known = Publications::default();
    assert!(writer.service.publish_parsed(&mut known).await.is_err());
    let site = Selection::Site("example.com".into());
    let local = writer.service.parsed(site.clone(), true).await?;
    assert!(local.incomplete);
    assert_eq!(local.views.len(), 1);
    let remote = index.service.parsed(site.clone(), false).await?;
    assert_eq!(remote.views, local.views);
    assert!(!remote.incomplete);
    traffic(&writer);
    writer.service.publish_parsed(&mut known).await?;
    assert_eq!(traffic(&writer).1, 0);
    attached.with_store(|store| keep(store, "https://example.org/terms", 2))?;
    writer.service.publish_parsed(&mut known).await?;
    let lag = index
        .service
        .parsed(Selection::Site("example.org".into()), false)
        .await?;
    assert!(lag.incomplete && lag.views.len() == 1, "{lag:?}");
    assert_eq!((lag.views[0].parsed, lag.views[0].committed), (1, 2));
    traffic(&writer);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(121)).await;
    tokio::time::resume();
    assert!(writer.service.publish_parsed(&mut known).await.is_err());
    assert_eq!(traffic(&writer).1, 0);
    let db = Connection::open(index.dir.path().join(parsed::DATABASE))?;
    db.execute("UPDATE entries SET issued=0", [])?;
    let expired = index.service.parsed(site, false).await?;
    assert!(expired.incomplete && expired.views.is_empty());
    index.service.expire_parsed().await?;
    assert!(
        !db.prepare("SELECT 1 FROM entries WHERE level >= 0")?
            .exists([])?
    );
    assert!(db.prepare("SELECT 1 FROM sites")?.exists([])?);
    Ok(())
}

#[tokio::test]
async fn the_thirteenth_independent_holder_is_unchecked_and_a_full_directory_returns_partial_work()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let index = Peer::new(&net, &lookup).await;
    let mut writers = Vec::new();
    let mut keys = Vec::new();
    for n in 0..=routes::CONTACTS {
        let writer = Peer::new(&net, &lookup).await;
        let mut store = holder(&writer, &[address(&index)].into())?;
        let id = keep(&mut store, TERMS, n)?;
        keys.push(owc_store::ParsedKey::new(TERMS, Some((7, id)))?);
        build(&writer, u64::MAX).await?;
        writer
            .service
            .publish_parsed(&mut Publications::default())
            .await?;
        writers.push((writer, store));
    }
    let site = Selection::Site("example.com".into());
    let plan = index.service.parsed(site.clone(), false).await?;
    assert!(plan.incomplete && !plan.limited);
    assert_eq!(plan.views.len(), writers.len());
    assert!(
        plan.views[..routes::CONTACTS]
            .iter()
            .all(|v| v.available == v.holders)
    );
    let last = plan.views.last().unwrap();
    assert_eq!(last.unchecked, last.holders);
    let exact = index
        .service
        .writer_heads("example.com", index.service.roots(), true)
        .await?
        .coverage(
            &index.service,
            "example.com",
            &keys,
            &vec![Hash::new([]); keys.len()],
            &mut Default::default(),
        )
        .await?;
    assert!(exact.iter().all(|outcome| outcome.ready));
    assert!(last.stale.is_empty() && last.available.is_empty());
    let sql = "select count(*) from captures where site='example.com'";
    let caps = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = Readers::new();
    let truncated = async || {
        let error = index
            .service
            .sql(sql, &readers, caps)
            .await
            .err()
            .expect("accepted incomplete SQL coverage");
        assert!(error.contains("discovery exceeded its limit"), "{error}");
    };
    truncated().await;
    let path = index.dir.path().join(parsed::DATABASE);
    let db = Connection::open(path)?;
    db.execute(
        "UPDATE entries SET data = x'00' WHERE level=-1 AND holder=?",
        [writers[0].0.id().as_bytes()],
    )?;
    let damaged = index.service.parsed(site.clone(), false).await?;
    assert!(damaged.incomplete);
    assert_eq!(damaged.views.len(), writers.len() - 1);
    let long = format!("https://example.com/z{}", "a".repeat(42000));
    for (writer, store) in &mut writers {
        keep(store, &long, 99)?;
        build(writer, u64::MAX).await?;
        writer
            .service
            .publish_parsed(&mut Publications::default())
            .await?;
    }
    let bytes: usize = db.query_row(
        "SELECT SUM(length(data)) FROM entries WHERE level=-1",
        [],
        |r| r.get(0),
    )?;
    assert!(bytes > protocol::MAX_METADATA);
    let full = index.service.parsed(site, false).await?;
    assert!(
        full.incomplete
            && full.limited
            && !full.views.is_empty()
            && full.views.len() < writers.len()
    );
    assert!(full.views.iter().all(|v| v.parts[0].captures == 2));
    truncated().await;
    Ok(())
}

#[test]
fn a_published_page_keeps_the_bytes_covered_by_its_signature() -> Result<()> {
    let original = br#"{"Parts":[[["example.com"],{"id":"a","version":"b","first":{"url":"https://example.com/","visit":null},"last":{"url":"https://example.com/","visit":null},"visits":1,"bytes":128}]]}"#;
    let page: parsed::Page = serde_json::from_slice(original)?;
    assert_eq!(serde_json::to_vec(&page)?, original);
    Ok(())
}
