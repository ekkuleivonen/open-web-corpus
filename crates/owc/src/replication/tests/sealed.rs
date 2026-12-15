use super::*;
use crate::parse_program;
use owc_query::{Answer, QueryLimits, Value};
use owc_store::{
    CaptureRecord, Part, RowsBuilder, RowsPolicy,
    sealed::{self, Catalog},
};

const SITE: &str = "example.com";
const SQL: &str = "SELECT c.capture_id,c.url,c.observed_at,c.http_status,c.peer,d.text,t.text FROM captures c JOIN dom d USING(capture_id) JOIN documents t USING(capture_id) WHERE c.site='example.com' AND d.name='h2' ORDER BY c.observed_at";
const ROLES: &[&str] = &[INDEX, parsed::SQL];

fn settings(peer: &Peer, json: &str) -> Result<()> {
    fs::write(peer.dir.path().join("contribution.json"), json)?;
    Ok(())
}

fn attach(peer: &Peer) -> Result<Arc<CrawlStore>> {
    settings(peer, r#"{"roles":["storage:index","compute:sql"]}"#)?;
    peer.attach()
}

fn add_capture(store: &CrawlStore, n: usize) -> Result<()> {
    let mut record = CaptureRecord::new("https://example.com/terms", n as i64, "terms");
    record.format = Some("html".into());
    record.http_status = Some(200);
    let body = format!("<h2>Cancellation {n}</h2><p>Full text</p>");
    store.with_store(|s| {
        s.record_response(
            &Part::whole_site(SITE),
            record,
            Some(body.as_bytes()),
            Some(body.as_bytes()),
        )
    })?;
    Ok(())
}

async fn seal(peer: &Peer, store: &CrawlStore, stream_bytes: u64, split_bytes: u64) -> Result<()> {
    build(
        peer,
        store,
        RowsPolicy {
            max_age: Duration::ZERO,
            stream_bytes,
            split_bytes,
            ..Default::default()
        },
    )
    .await
}

async fn build(peer: &Peer, store: &CrawlStore, policy: RowsPolicy) -> Result<()> {
    let builder = RowsBuilder::start_with(
        peer.dir.path().into(),
        parse_program::parse_program(Default::default()),
        store.readers().clone(),
        policy,
        |e| panic!("{e}"),
    );
    timeout(Duration::from_secs(20), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

async fn query(peer: &Peer, store: &CrawlStore, sql: &str) -> Answer {
    owc_query::ask(
        peer.dir.path(),
        sql,
        QueryLimits::of_this_machine().unwrap(),
        store.readers(),
    )
    .await
    .unwrap()
}

async fn rows(mut answer: Answer) -> Vec<Vec<Value>> {
    let mut result = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        result.extend(batch.unwrap());
    }
    result
}

fn folder(peer: &Peer) -> Result<PathBuf> {
    Ok(sealed::folders(peer.dir.path(), false)?.remove(0))
}

#[tokio::test]
async fn a_sealed_update_only_sends_missing_blobs_and_survives_an_offline_restart() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    a.enable_gc().await?;
    for n in 1..=2 {
        add_capture(&writer, n)?;
    }
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let alone = a.service.maintain_parts(&BTreeMap::new(), 0).await?;
    assert_eq!((alone.local_captures, alone.under_replicated), (2, 1));
    let contributions = [b.contribution(ROLES)].into();
    let initial = a.service.maintain_parts(&contributions, 1).await?;
    assert_eq!(
        (initial.protected, initial.ready_copies),
        (1, 2),
        "{initial:?}"
    );
    settings(&b, r#"{"roles":["storage:index"]}"#)?;
    let withdrawn = a.service.maintain_parts(&contributions, 1).await?;
    assert_eq!(
        (
            withdrawn.confirmed_copies,
            withdrawn.reachable_copies,
            withdrawn.ready_copies,
            withdrawn.under_replicated
        ),
        (2, 2, 1, 1)
    );
    settings(&b, r#"{"roles":["storage:index","compute:sql"]}"#)?;
    let before = rows(query(&a, &writer, SQL).await).await;
    assert_eq!(before.len(), 2);
    assert_eq!(rows(query(&b, &reader, SQL).await).await, before);
    let folder = folder(&b)?;
    let old = Catalog::read(&folder)?;
    let first = b.service.copies.payload.swap(0, Ordering::Relaxed);
    let manifest = b.service.copies.manifests.swap(0, Ordering::Relaxed);
    assert_eq!(first, old.blobs().map(|b| b.bytes).sum::<u64>());
    let outgoing = sealed::folders(a.dir.path(), true)?.remove(0);
    let mut unchanged = Vec::new();
    for blob in old.blobs() {
        for dir in [&outgoing, &folder] {
            let path = blob.path(dir);
            unchanged.push((path.clone(), disk::Stamp::read(&path)?));
        }
    }
    let footprint = || -> Result<u64> {
        let mut bytes = 0;
        for item in fs::read_dir(&folder)? {
            bytes += item?.metadata()?.len();
        }
        Ok(bytes)
    };
    let initial_disk = footprint()?;
    let used = b.service.used();
    add_capture(&writer, 3)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    for limits in [
        r#"{"roles":["storage:index"]}"#,
        r#"{"roles":["compute:sql"]}"#,
        r#"{"cpu_millicores":0}"#,
        r#"{"memory_bytes":1}"#,
        r#"{"disk_bytes":1}"#,
    ] {
        settings(&b, limits)?;
        let failed = a.service.maintain_parts(&contributions, 2).await?;
        assert_eq!((failed.protected, failed.under_replicated), (0, 1));
        assert_eq!(rows(query(&b, &reader, SQL).await).await, before);
        assert_eq!(b.service.used(), used);
    }
    settings(&b, r#"{"roles":["storage:index","compute:sql"]}"#)?;
    b.service.unreachable.lock().unwrap().insert(a.id());
    let retired = b.service.maintain_parts(&BTreeMap::new(), 2).await?;
    b.service.unreachable.lock().unwrap().clear();
    assert_eq!((retired.unknown, retired.ready_copies), (1, 0));
    b.service.copies.manifests.store(0, Ordering::Relaxed);
    b.service.lose_acceptance.store(true, Ordering::Relaxed);
    let confirmed = a.service.maintain_parts(&contributions, 3).await?;
    assert_eq!(confirmed.protected, 1, "{confirmed:?}");
    let update = b.service.copies.payload.swap(0, Ordering::Relaxed);
    let current = Catalog::read(&folder)?;
    let bytes = current.blobs().map(|b| b.bytes).sum::<u64>();
    assert_eq!(bytes, first + update);
    assert!(update > 0 && update < first);
    for (path, stamp) in unchanged {
        assert_eq!(disk::Stamp::read(&path)?, stamp, "{}", path.display());
    }
    let update_manifest = b.service.copies.manifests.load(Ordering::Relaxed);
    println!(
        "sealed bytes: {first} + {manifest} manifest initially, {update} + {update_manifest} manifest on update; {bytes} complete payload; local files including catalog and receipts: {initial_disk} then {}",
        footprint()?
    );
    let expected = rows(query(&a, &writer, SQL).await).await;
    assert_eq!(expected.len(), 3);
    let cache = a.service.cache.get().unwrap();
    let hash = Hash::from_bytes(*current.blobs().last().unwrap().hash);
    timeout(Duration::from_secs(10), async {
        while cache.has(hash).await.unwrap() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    a.router.shutdown().await?;
    drop(reader);
    let b = b.restart(&net, &MemoryLookup::new()).await;
    let reader = b.attach()?;
    assert_eq!(b.service.used(), disk::stored(&b.service.dir)?);
    assert!(disk::inventory(&b.service.dir)?.is_empty());
    assert!(
        !b.dir.path().join("parts").exists()
            || owc_store::discovery_parts(b.dir.path())?.is_empty()
    );
    assert_eq!(rows(query(&b, &reader, SQL).await).await, expected);
    assert!(
        rows(query(&b, &reader, &SQL.replace("'h2'", "'h3'")).await)
            .await
            .is_empty()
    );
    let site = owc_control::parsed::Selection::Site(SITE.into());
    assert!(!b.service.parsed(site.clone(), true).await?.incomplete);
    let mut conflicting = Catalog::read(&folder)?;
    conflicting.active[0] = a.service.sign_wrong_inputs(&conflicting.active[0])?;
    conflicting.publish(&folder)?;
    assert!(b.service.parsed(site, true).await?.incomplete);
    Ok(())
}

#[tokio::test]
async fn a_query_keeps_its_old_files_through_interruption_compaction_and_a_split() -> Result<()> {
    use owc_control::parsed::Selection;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let contributions = [b.contribution(ROLES)].into();
    a.service
        .routes([(b.id(), b.service.endpoint.addr())].into())?;
    b.service
        .routes([(a.id(), a.service.endpoint.addr())].into())?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    let selection = Selection::Site(SITE.into());
    for peer in [&a, &b] {
        peer.service
            .publish_parsed(&mut parsed::Publications::default())
            .await?;
    }
    let before = a.service.parsed(selection.clone(), false).await?;
    assert!(!before.incomplete, "{before:?}");
    assert_eq!(before.views.len(), 1);
    let parent = &before.views[0];
    assert_eq!(parent.available.len(), 2);
    assert_eq!(parent.sealed.as_ref().unwrap().holders.len(), 2);
    let saved = rows(query(&b, &reader, SQL).await).await;
    let dir = folder(&b)?;
    let old = Catalog::read(&dir)?.blobs().next().unwrap().path(&dir);
    add_capture(&writer, 2)?;
    let pending = a.service.maintain_parts(&contributions, 1).await?;
    assert_eq!(pending.open_captures, 1);
    let live = a.service.parsed(selection.clone(), true).await?;
    assert_eq!(live.views[0].committed, 2);
    assert_eq!(live.views[0].sealed.as_ref().unwrap().captures, 1);
    seal(&a, &writer, 1, u64::MAX).await?;
    b.service.copies.interrupt.store(true, Ordering::Relaxed);
    let interrupted = a.service.maintain_parts(&contributions, 2).await?;
    assert_eq!(interrupted.under_replicated, 1);
    b.service.unreachable.lock().unwrap().insert(a.id());
    assert_eq!(
        b.service.maintain_parts(&BTreeMap::new(), 2).await?.unknown,
        1
    );
    assert_eq!(rows(query(&b, &reader, SQL).await).await, saved);
    assert!(!fs::read_dir(&dir)?.any(|e| {
        e.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".partial-")
    }));
    b.service.unreachable.lock().unwrap().clear();
    let pause = reader.readers().pause();
    let running = query(&b, &reader, SQL).await;
    assert_eq!(
        a.service.maintain_parts(&contributions, 3).await?.protected,
        1
    );
    assert!(
        owc_store::snapshot(&b.service.dir)?[0].ranges[0]
            .iter()
            .all(|f| f.format == owc_store::RowsFormat::Parquet)
    );
    add_capture(&writer, 0)?;
    seal(&a, &writer, 1, 1).await?;
    let alone = a.service.maintain_parts(&BTreeMap::new(), 4).await?;
    assert_eq!(alone.under_replicated, 3);
    let outgoing = sealed::folders(a.dir.path(), true)?.remove(0);
    let source = outgoing.file_name().unwrap().to_str().unwrap().parse()?;
    let children = Catalog::read(&outgoing)?;
    let send = |peer: &Peer, i: usize| {
        let key = parsed::PartKey::new(source, &children.active[i]).unwrap();
        let receipts = [(a.id(), a.service.statement(key, true))].into();
        a.service
            .exchange(peer.id().into(), Session::KeepPart(key, receipts))
    };
    assert!(matches!(send(&b, 0).await?, Reply::Staged { fresh: true }));
    assert!(matches!(send(&b, 1).await?, Reply::Staged { fresh: true }));
    let staged = Catalog::read(&dir)?;
    let child = staged.pending[0]
        .view
        .blobs
        .iter()
        .find(|blob| {
            !staged.active[0]
                .view
                .blobs
                .iter()
                .any(|b| b.hash == blob.hash)
        })
        .unwrap();
    fs::write(child.path(&dir), vec![0; child.bytes as usize])?;
    assert!(matches!(send(&b, 2).await?, Reply::Refused));
    assert_eq!(Catalog::read(&dir)?.active.len(), 1);
    assert!(b.service.parsed(selection.clone(), true).await?.incomplete);
    let c = Peer::new(&net, &lookup).await;
    let _third = attach(&c)?;
    assert!(matches!(send(&c, 0).await?, Reply::State(s) if s.stored));
    let partial = c.service.parsed(selection.clone(), true).await?;
    assert!(partial.incomplete && partial.views[0].available.is_empty());
    assert_eq!(
        partial.views[0].partial.as_ref().unwrap()[&c.id().to_string()].len(),
        1
    );
    let split = a.service.maintain_parts(&contributions, 4).await?;
    assert_eq!(split.under_replicated, 2, "{split:?}");
    assert_eq!(
        a.service.maintain_parts(&contributions, 5).await?.protected,
        3
    );
    assert!(old.exists());
    drop(pause);
    assert_eq!(rows(running).await, saved);
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 3);
    a.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let replaced = a.service.parsed(selection.clone(), false).await?;
    assert_eq!(replaced.views.len(), 1);
    assert_eq!(replaced.views[0].available, [a.id().to_string()]);
    assert_eq!(replaced.views[0].parts.len(), 3);
    b.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let current = b.service.parsed(selection.clone(), false).await?;
    assert!(!current.incomplete, "{current:?}");
    assert_eq!(current.views[0].available.len(), 2);
    assert!(
        current.views[0]
            .parts
            .iter()
            .all(|part| part.id != parent.parts[0].id)
    );
    let problems = || -> Result<Vec<owc_control::Problem>> {
        let mut problems = Vec::new();
        assert!(!b.service.sealed_parts(&mut problems)?.is_empty());
        Ok(problems)
    };
    assert_eq!(problems()?, []);
    let catalog = Catalog::read(&dir)?;
    let damaged = catalog.blobs().next().unwrap();
    fs::write(damaged.path(&dir), vec![0; damaged.bytes as usize])?;
    let found = problems()?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].what, damaged.path(&dir).display().to_string());
    let plan = b.service.parsed(selection, true).await?;
    assert!(plan.incomplete && plan.views.is_empty());
    b.service.copies.payload.store(0, Ordering::Relaxed);
    assert_eq!(
        a.service.maintain_parts(&contributions, 6).await?.protected,
        3
    );
    assert_eq!(problems()?, []);
    assert_eq!(
        b.service.copies.payload.load(Ordering::Relaxed),
        damaged.bytes
    );
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 3);
    assert!(!old.exists());
    Ok(())
}

#[tokio::test]
async fn the_surviving_sql_holder_waits_through_grace_and_repairs_without_the_writer() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let d = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let spare = attach(&c)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let expected = rows(query(&a, &writer, SQL).await).await;
    let contributions = [
        b.contribution(ROLES),
        c.contribution(ROLES),
        d.contribution(&[INDEX, ARCHIVE]),
    ]
    .into();
    a.service.reliable.lock().unwrap().insert(b.id());
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    assert!(sealed::folders(c.dir.path(), false)?.is_empty());
    assert!(sealed::folders(d.dir.path(), false)?.is_empty());
    b.service.unreachable.lock().unwrap().insert(a.id());
    let absent = b.service.maintain_parts(&contributions, 1).await?;
    assert_eq!(
        (
            absent.confirmed_copies,
            absent.ready_copies,
            absent.offline_copies
        ),
        (2, 1, 1)
    );
    b.service.unreachable.lock().unwrap().clear();
    assert_eq!(
        b.service
            .maintain_parts(&contributions, 86400)
            .await?
            .protected,
        1
    );
    a.router.shutdown().await?;
    b.service.unreachable.lock().unwrap().insert(a.id());
    assert_eq!(
        b.service
            .maintain_parts(&contributions, 86401)
            .await?
            .offline_copies,
        1
    );
    drop(reader);
    let b = b.restart(&net, &lookup).await;
    let _reader = b.attach()?;
    b.service.unreachable.lock().unwrap().insert(a.id());
    assert_eq!(
        b.service
            .maintain_parts(&contributions, 172800)
            .await?
            .under_replicated,
        1
    );
    assert!(sealed::folders(c.dir.path(), false)?.is_empty());
    assert_eq!(
        b.service
            .maintain_parts(&contributions, 172801)
            .await?
            .protected,
        1
    );
    assert_eq!(rows(query(&c, &spare, SQL).await).await, expected);
    assert_eq!(
        c.service.maintain(&contributions, 172802).await?.protected,
        0
    );
    assert!(disk::inventory(&c.service.dir)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_late_limit_change_prevents_confirmation_and_retired_copies_stay_retired() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let contributions = [b.contribution(ROLES)].into();
    let gate = b.service.reply_gate.lock().await;
    let revoke = async {
        timeout(Duration::from_secs(10), b.service.reached_gate.notified()).await?;
        settings(&b, r#"{"disk_bytes":1}"#)?;
        drop(gate);
        Ok::<_, anyhow::Error>(())
    };
    let (status, ()) = tokio::try_join!(a.service.maintain_parts(&contributions, 0), revoke)?;
    assert_eq!(status.under_replicated, 1);
    assert_eq!(b.service.used(), 0);
    assert!(owc_store::snapshot(b.dir.path())?.is_empty());
    settings(&b, "{}")?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 1).await?.protected,
        1
    );
    add_capture(&writer, 2)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    assert_eq!(
        a.service
            .maintain_parts(&BTreeMap::new(), 2)
            .await?
            .under_replicated,
        1
    );
    let spare = [c.contribution(ROLES)].into();
    assert_eq!(b.service.maintain_parts(&spare, 3).await?.unknown, 1);
    drop(reader);
    a.router.shutdown().await?;
    let b = b.restart(&net, &lookup).await;
    let reader = b.attach()?;
    b.service.unreachable.lock().unwrap().insert(a.id());
    for at in [4, 86404] {
        let status = b.service.maintain_parts(&spare, at).await?;
        assert_eq!((status.unknown, status.protected), (1, 0));
    }
    assert!(sealed::folders(c.dir.path(), false)?.is_empty());
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 1);
    let current = folder(&b)?.join("current");
    fs::remove_file(current)?;
    assert!(owc_store::snapshot(b.dir.path()).is_err());
    Ok(())
}

#[tokio::test]
async fn a_sealed_heading_waits_for_the_same_captures_links_before_becoming_visible() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let contributions = [b.contribution(ROLES)].into();
    let at = |minute| {
        build(
            &a,
            &writer,
            RowsPolicy {
                now: Box::new(move || std::time::UNIX_EPOCH + Duration::from_secs(minute * 60)),
                ..Default::default()
            },
        )
    };
    add_capture(&writer, 1)?;
    at(0u64).await?;
    let mut record = CaptureRecord::new("https://example.com/terms", 2, "terms");
    record.format = Some("html".into());
    record.http_status = Some(200);
    let page = b"<h2>Later heading</h2><a href='/second'>Second</a>";
    writer.with_store(|s| {
        s.record_response(&Part::whole_site(SITE), record, Some(page), Some(page))
    })?;
    at(14).await?;
    let open = a.service.maintain_parts(&contributions, 14).await?;
    assert_eq!((open.open_captures, open.local_captures), (2, 0));
    assert!(sealed::folders(b.dir.path(), false)?.is_empty());
    let full = rows(query(&a, &writer, SQL).await).await;
    assert_eq!(full.len(), 2);
    assert_eq!(
        rows(query(&a, &writer, "SELECT capture_id FROM links").await)
            .await
            .len(),
        1
    );
    at(15).await?;
    let mixed = a.service.maintain_parts(&contributions, 15).await?;
    assert_eq!((mixed.protected, mixed.open_captures), (1, 1));
    assert_eq!(rows(query(&b, &reader, SQL).await).await, full[..1]);
    assert_eq!(
        rows(query(&b, &reader, "SELECT capture_id FROM captures").await)
            .await
            .len(),
        1
    );
    let plan = b
        .service
        .parsed(owc_control::parsed::Selection::Site(SITE.into()), true)
        .await?;
    assert!(plan.incomplete);
    assert_eq!((plan.views[0].parsed, plan.views[0].committed), (1, 2));
    at(29).await?;
    let done = a.service.maintain_parts(&contributions, 29).await?;
    assert_eq!((done.protected, done.open_captures), (1, 0));
    assert_eq!(rows(query(&b, &reader, SQL).await).await, full);
    assert_eq!(
        rows(query(&b, &reader, "SELECT capture_id FROM links").await)
            .await
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_staged_child_does_not_block_repair_when_its_sibling_will_not_fit() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let spare = attach(&c)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let contributions = [b.contribution(ROLES)].into();
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    add_capture(&writer, 2)?;
    seal(&a, &writer, 1, 1).await?;
    assert_eq!(
        a.service
            .maintain_parts(&BTreeMap::new(), 1)
            .await?
            .under_replicated,
        2
    );
    let folder = folder(&b)?;
    let source = folder.file_name().unwrap().to_str().unwrap().parse()?;
    let outgoing = sealed::folders(a.dir.path(), true)?.remove(0);
    let children = Catalog::read(&outgoing)?;
    let first = parsed::PartKey::new(source, &children.active[0])?;
    let receipts = [(a.id(), a.service.statement(first, true))].into();
    let reply = a
        .service
        .exchange(b.id().into(), Session::KeepPart(first, receipts))
        .await?;
    assert!(matches!(reply, Reply::Staged { fresh: true }));
    let cap = b.service.used() + folder.join("current").metadata()?.len();
    settings(&b, &format!(r#"{{"disk_bytes":{cap}}}"#))?;
    let contributions = [b.contribution(ROLES), c.contribution(ROLES)].into();
    let status = a.service.maintain_parts(&contributions, 2).await?;
    assert_eq!(status.protected, 2, "{status:?}");
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 1);
    assert_eq!(
        rows(query(&c, &spare, SQL).await).await,
        rows(query(&a, &writer, SQL).await).await
    );
    Ok(())
}

#[tokio::test]
async fn a_returning_holder_reports_the_gap_then_catches_up_from_the_new_holder() -> Result<()> {
    use owc_control::parsed::Selection;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let _spare = attach(&c)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let contributions = [b.contribution(ROLES)].into();
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    add_capture(&writer, 2)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let expected = rows(query(&a, &writer, SQL).await).await;
    let contributions = [c.contribution(ROLES)].into();
    assert_eq!(
        a.service.maintain_parts(&contributions, 1).await?.protected,
        1
    );
    assert_eq!(
        b.service.maintain_parts(&contributions, 2).await?.unknown,
        1
    );
    a.router.shutdown().await?;
    drop(reader);
    let b = b.restart(&net, &lookup).await;
    let reader = b.attach()?;
    b.service.unreachable.lock().unwrap().insert(a.id());
    for peer in [&b, &c] {
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    b.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let site = Selection::Site(SITE.into());
    let gap = index.service.parsed(site.clone(), false).await?;
    assert!(gap.incomplete && gap.views.len() == 1, "{gap:?}");
    assert!(gap.views[0].holders.is_empty());
    assert!(gap.views[0].sealed.as_ref().unwrap().holders.is_empty());
    assert!(
        !b.service
            .parsed(Selection::Site("unrelated.org".into()), true)
            .await?
            .incomplete
    );
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 1);
    c.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let dir = folder(&c)?;
    let source = dir.file_name().unwrap().to_str().unwrap().parse()?;
    let entry = Catalog::read(&dir)?.active.remove(0);
    let lower = Hash::new(minicbor::to_vec(&entry.view.lower)?);
    let file = entry.view.blobs[0].path(&dir);
    let missing = file.with_extension("missing");
    fs::rename(&file, &missing)?;
    let reply = b
        .service
        .exchange(
            c.id().into(),
            Session::RefreshPart(source, entry.generation, lower),
        )
        .await?;
    assert!(matches!(reply, Reply::State(s) if !s.stored));
    fs::rename(missing, file)?;
    b.service.maintain_parts(&contributions, 3).await?;
    assert_eq!(rows(query(&b, &reader, SQL).await).await, expected);
    let status = b.service.maintain_parts(&contributions, 4).await?;
    assert_eq!((status.unknown, status.protected), (0, 1));
    b.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let ready = index.service.parsed(site, false).await?;
    assert!(
        !ready.incomplete && ready.views[0].available.len() == 2,
        "{ready:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_false_supersession_cannot_stop_a_healthy_holder_repairing_a_shortfall() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let _reader = attach(&b)?;
    let spare = attach(&c)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    let contributions = [b.contribution(ROLES)].into();
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    let folder = folder(&b)?;
    let mut catalog = Catalog::read(&folder)?;
    let entry = &mut catalog.active[0];
    entry.generation += 1;
    let mut proof: serde_json::Value = serde_json::from_slice(&entry.proof)?;
    proof["seal"]["generation"] = entry.generation.into();
    entry.proof = serde_json::to_vec(&proof)?.into();
    catalog.publish(&folder)?;
    let contributions = [b.contribution(ROLES), c.contribution(ROLES)].into();
    let status = a.service.maintain_parts(&contributions, 1).await?;
    assert_eq!((status.unknown, status.protected), (0, 1));
    assert_eq!(rows(query(&c, &spare, SQL).await).await.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_open_only_split_child_does_not_hold_a_sealed_sibling_hostage() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let contributions = [b.contribution(ROLES)].into();
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        1
    );
    let folder = folder(&b)?;
    let parent = Catalog::read(&folder)?.active[0].view.range.id;
    add_capture(&writer, 2)?;
    build(
        &a,
        &writer,
        RowsPolicy {
            split_bytes: 1,
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(owc_store::snapshot(&a.service.dir)?[0].ranges.len(), 2);
    let status = a.service.maintain_parts(&contributions, 1).await?;
    assert_eq!(
        (status.open_captures, status.protected),
        (1, 1),
        "{status:?}"
    );
    let split = Catalog::read(&folder)?;
    assert!(split.pending.is_empty());
    assert_ne!(split.active[0].view.range.id, parent);
    assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 1);
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    a.service.maintain_parts(&contributions, 2).await?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 3).await?.protected,
        2
    );
    assert_eq!(
        rows(query(&b, &reader, SQL).await).await,
        rows(query(&a, &writer, SQL).await).await
    );
    Ok(())
}

#[tokio::test]
async fn a_capped_export_keeps_protecting_the_last_seal_and_reuses_unchanged_ranges() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    let contributions = [b.contribution(ROLES)].into();
    add_capture(&writer, 1)?;
    add_capture(&writer, 2)?;
    seal(&a, &writer, 1, 1).await?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 0).await?.protected,
        2
    );
    let outgoing = sealed::folders(a.dir.path(), true)?.remove(0);
    let old = Catalog::read(&outgoing)?;
    let untouched = old.active[0].view.blobs[0].path(&outgoing);
    let stamp = disk::Stamp::read(&untouched)?;
    let used = a.service.used();
    add_capture(&writer, 3)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    for limits in [r#"{"disk_bytes":1}"#, r#"{"memory_bytes":16}"#] {
        settings(&a, limits)?;
        let status = a.service.maintain_parts(&contributions, 1).await?;
        assert_eq!(
            (status.protected, status.unknown, status.open_captures),
            (2, 1, 1),
            "{status:?}"
        );
        assert_eq!(a.service.used(), used);
        assert_eq!(Catalog::read(&outgoing)?.marks, old.marks);
        assert_eq!(rows(query(&b, &reader, SQL).await).await.len(), 2);
    }
    assert_eq!(b.service.copies.verifications.swap(0, Ordering::Relaxed), 2);
    settings(&a, "{}")?;
    a.service.maintain_parts(&contributions, 2).await?;
    assert_eq!(
        a.service.maintain_parts(&contributions, 3).await?.protected,
        2
    );
    assert_eq!(b.service.copies.verifications.load(Ordering::Relaxed), 1);
    assert_eq!(disk::Stamp::read(&untouched)?, stamp);
    assert_eq!(
        rows(query(&b, &reader, SQL).await).await,
        rows(query(&a, &writer, SQL).await).await
    );
    Ok(())
}

#[tokio::test]
async fn an_upgrade_accounts_for_old_copies_but_only_reclaims_replaced_writer_files() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = attach(&a)?;
    let reader = attach(&b)?;
    add_capture(&writer, 1)?;
    seal(&a, &writer, u64::MAX, u64::MAX).await?;
    assert_eq!(
        a.service
            .maintain_parts(&[b.contribution(ROLES)].into(), 0)
            .await?
            .protected,
        1
    );
    let move_aside = |peer: &Peer, writer: bool| -> Result<PathBuf> {
        let folder = sealed::folders(peer.dir.path(), writer)?.remove(0);
        let parent = folder.parent().unwrap();
        let name = if writer { "outgoing-v0" } else { "copies-v0" };
        let previous = parent.with_file_name(name);
        let used = disk::stored(peer.dir.path())?;
        fs::rename(parent, &previous)?;
        assert_eq!(disk::stored(peer.dir.path())?, used);
        Ok(previous.join(folder.file_name().unwrap()))
    };
    let old_writer = move_aside(&a, true)?;
    let old_replica = move_aside(&b, false)?;
    let preserved = Catalog::read(&old_replica)?.active.remove(0);
    drop(reader);
    let b = b.restart(&net, &lookup).await;
    let _reader = b.attach()?;
    let old = b.service.maintain_parts(&BTreeMap::new(), 1).await?;
    assert_eq!((old.unknown, old.protected), (1, 0));
    preserved.view.verify(&old_replica)?;
    settings(&a, r#"{"disk_bytes":1}"#)?;
    a.service.maintain_parts(&BTreeMap::new(), 2).await?;
    assert!(old_writer.join("current").is_file());
    settings(&a, "{}")?;
    let reader = writer.readers().enter();
    let pending = a.service.maintain_parts(&BTreeMap::new(), 3).await?;
    assert_eq!(pending.unknown, 1);
    assert!(old_writer.join("current").is_file());
    let held = a.service.used();
    let stored = parsed::stored(a.dir.path())?;
    drop(reader);
    let status = a.service.maintain_parts(&BTreeMap::new(), 4).await?;
    assert_eq!((status.unknown, status.under_replicated), (0, 1));
    assert!(!old_writer.exists());
    assert_eq!(
        held - a.service.used(),
        stored - parsed::stored(a.dir.path())?
    );
    let new = sealed::folders(a.dir.path(), true)?.remove(0);
    Catalog::read(&new)?.active[0].view.verify(&new)?;
    Ok(())
}

#[tokio::test]
async fn sealed_warc_checks_confirm_only_the_ids_in_each_surviving_parsed_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let origin = Peer::new(&net, &lookup).await;
    let archive = Peer::new(&net, &lookup).await;
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let writer = attach(&origin)?;
    let _first = attach(&first)?;
    let _second = attach(&second)?;
    for n in 1..=2 {
        add_capture(&writer, n)?;
    }
    let original = writer.with_store(|s| s.seal())?.unwrap();
    let segment = Segment::parse(&original).unwrap();
    for peer in [&archive, &first] {
        let replica = segment.path(&peer.service.dir, "replicas");
        fs::create_dir_all(replica.parent().unwrap())?;
        fs::copy(&original, replica)?;
    }
    seal(&origin, &writer, 1, 1).await?;
    origin.service.maintain_parts(&BTreeMap::new(), 0).await?;
    let outgoing = sealed::folders(origin.dir.path(), true)?.remove(0);
    let source = outgoing.file_name().unwrap().to_str().unwrap().parse()?;
    let parts = Catalog::read(&outgoing)?.active;
    assert_eq!(parts.len(), 2);
    let mut routes = Servers::new();
    for (holder, entry) in [&first, &second].into_iter().zip(parts) {
        let key = parsed::PartKey::new(source, &entry)?;
        let receipts = [(origin.id(), origin.service.statement(key, true))].into();
        let reply = origin
            .service
            .exchange(holder.id().into(), Session::KeepPart(key, receipts))
            .await?;
        assert!(matches!(reply, Reply::State(s) if s.stored));
        routes.insert(holder.id(), holder.service.endpoint.addr());
    }
    origin.router.shutdown().await?;
    settings(&archive, r#"{"roles":["storage:archive"]}"#)?;
    archive.service.routes(routes)?;
    let (id, contribution) = first.contribution(ROLES);
    archive
        .service
        .neighbours
        .lock()
        .unwrap()
        .set_contribution(id, contribution);
    let logs = owc_logs::Logs::default();
    settings(&first, "{}")?;
    let local = first.service.check_segment(segment, &logs).await?;
    assert_eq!(
        (local.confirmed, local.accepted, local.complete),
        (1, 0, false)
    );
    assert!(first.service.attempts.lock().unwrap().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    for (n, holder) in [(1, &first), (2, &second)] {
        holder
            .service
            .publish_parsed(&mut parsed::Publications::default())
            .await?;
        let batch = archive.service.check_segment(segment, &logs).await?;
        assert_eq!(
            (batch.confirmed, batch.accepted, batch.complete),
            (n, 0, n == 2)
        );
        assert!(archive.service.attempts.lock().unwrap().is_empty());
    }
    Ok(())
}

pub(super) mod distributed;

#[tokio::test]
async fn archive_and_parsed_copies_prefer_another_fleet_but_do_not_require_it() -> Result<()> {
    for diverse in [true, false] {
        let net = Network::new(None).unwrap();
        let lookup = MemoryLookup::new();
        let b = Peer::new(&net, &lookup).await;
        let c = Peer::new(&net, &lookup).await;
        let (same, other) = if b.id() < c.id() { (b, c) } else { (c, b) };
        let a = same.in_fleet(&net, &lookup).await?;
        let writer = attach(&a)?;
        let _same = attach(&same)?;
        let _other = attach(&other)?;
        let roles = &[INDEX, parsed::SQL, ARCHIVE];
        let mut contributions = BTreeMap::from([a.contribution(roles), same.contribution(roles)]);
        if diverse {
            contributions.extend([other.contribution(roles)]);
        }
        for peer in [&a, &same, &other] {
            settings(peer, "{}")?;
        }
        for peer in [&same, &other] {
            a.service.fleets.admit(peer.id(), peer.service.fleets.own)?;
        }
        add_capture(&writer, 1)?;
        writer.with_store(|s| s.seal())?;
        seal(&a, &writer, u64::MAX, u64::MAX).await?;
        assert_eq!(a.service.maintain(&contributions, 0).await?.protected, 1);
        a.service.reliable.lock().unwrap().clear();
        assert_eq!(
            a.service.maintain_parts(&contributions, 0).await?.protected,
            1
        );
        for (peer, copies) in [
            (&same, usize::from(!diverse)),
            (&other, usize::from(diverse)),
        ] {
            assert_eq!(peer.replicas()?, copies);
            assert_eq!(sealed::folders(peer.dir.path(), false)?.len(), copies);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_newer_signed_seal_supersedes_an_open_publication_without_adding_a_holder() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let origin = Peer::new(&net, &lookup).await;
    let copy = Peer::new(&net, &lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    let writer = attach(&origin)?;
    let _reader = attach(&copy)?;
    let roots = Servers::from([(origin.id(), origin.service.endpoint.addr())]);
    for peer in [&copy, &fetcher] {
        peer.service.routes(roots.clone())?;
    }
    settings(&fetcher, r#"{"roles":[]}"#)?;
    let publish = async |peer: &Peer| {
        peer.service
            .publish_parsed(&mut parsed::Publications::default())
            .await
    };
    add_capture(&writer, 1)?;
    build(&origin, &writer, RowsPolicy::default()).await?;
    publish(&origin).await?;
    let plan = async || {
        fetcher
            .service
            .parsed(owc_control::parsed::Selection::Site(SITE.into()), false)
            .await
    };
    let open = plan().await?;
    assert!(!open.incomplete && open.views[0].sealed.is_none());
    seal(&origin, &writer, u64::MAX, u64::MAX).await?;
    let contributions = [copy.contribution(ROLES)].into();
    assert_eq!(
        origin
            .service
            .maintain_parts(&contributions, 0)
            .await?
            .protected,
        1
    );
    publish(&copy).await?;
    let sealed = plan().await?;
    assert_ne!(sealed.views[0].version, open.views[0].version);
    assert_eq!(sealed.views[0].holders, [copy.id().to_string()]);
    assert!(!sealed.incomplete, "{sealed:?}");
    let local = fetcher.attach()?;
    settings(&fetcher, "{}")?;
    let capture = delivery::prepare_capture(&local, "https://example.com/terms", 2);
    assert_eq!(
        delivery::submit(&fetcher, &live::Choices::default(), &capture).await,
        (
            Some(origin.id()),
            owc_crawl::archival::WriteResult::Confirmed
        )
    );
    let missed = delivery::prepare_capture(&local, "https://example.com/terms", 3);
    local.with_store(|store| store.receive(SITE, &missed))?;
    let segment = Segment::parse(&local.with_store(|store| store.seal())?.unwrap()).unwrap();
    let check = async || {
        fetcher
            .service
            .check_segment(segment, &owc_logs::Logs::default())
            .await
    };
    fetcher.service.payloads.lock().unwrap().clear();
    let db = rusqlite::Connection::open(origin.dir.path().join(parsed::DATABASE))?;
    let original: Vec<u8> = db.query_row(
        "SELECT data FROM entries WHERE level=-1 AND holder=?",
        [copy.id().as_bytes()],
        |row| row.get(0),
    )?;
    let mut forged: serde_json::Value = serde_json::from_slice(&original)?;
    let generation = &mut forged["Head"]["seal"]["seal"]["generation"];
    *generation = (generation.as_u64().unwrap() + 1).into();
    let replace = "UPDATE entries SET data=? WHERE level=-1 AND holder=?";
    db.execute(
        replace,
        (serde_json::to_vec(&forged)?, copy.id().as_bytes()),
    )?;
    assert!(
        fetcher
            .service
            .writer_heads(SITE, roots.clone(), false)
            .await
            .is_err()
    );
    let unverified = check().await?;
    assert_eq!((unverified.confirmed, unverified.accepted), (0, 0));
    assert!(
        matches!(
            unverified.pending,
            Some(catchup::Reason::Problem(
                "incomplete or unverified parsed directory"
            ))
        ),
        "{unverified:?}"
    );
    assert!(fetcher.service.payloads.lock().unwrap().is_empty());
    db.execute(replace, (original, copy.id().as_bytes()))?;
    assert_eq!(check().await?.accepted, 1);
    assert_eq!(fetcher.service.payloads.lock().unwrap()[0].0, origin.id());
    publish(&origin).await?;
    let current = fetcher.service.writer_heads(SITE, roots, false).await?;
    assert_eq!(
        current
            .writers(&fetcher.service, "https://example.com/terms")
            .await?[0]
            .1
            .id,
        origin.id()
    );
    Ok(())
}
