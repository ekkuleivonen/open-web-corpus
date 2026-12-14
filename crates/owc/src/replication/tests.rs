mod crawling;
mod delivery;
mod planning;
mod sealed;

use super::*;
use iroh::{SecretKey, address_lookup::memory::MemoryLookup, endpoint::presets, protocol::Router};
use owc_control::{ErrorCode, Offer};
use std::{fs, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::time::timeout;

struct Peer {
    service: Arc<Replication>,
    router: Router,
    dir: TempDir,
}

impl Peer {
    async fn new(network: &Network, lookup: &MemoryLookup) -> Self {
        Self::open(
            network,
            lookup,
            tempfile::tempdir().unwrap(),
            SecretKey::generate(),
        )
        .await
    }

    async fn open(network: &Network, lookup: &MemoryLookup, dir: TempDir, key: SecretKey) -> Self {
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .secret_key(key)
            .address_lookup(lookup.clone())
            .bind()
            .await
            .unwrap();
        lookup.add_endpoint_info(endpoint.addr());
        let service = Arc::new(Replication::open(dir.path(), network, endpoint.clone()).unwrap());
        let router = Router::builder(endpoint)
            .accept(ALPN, service.clone())
            .spawn();
        Self {
            service,
            router,
            dir,
        }
    }

    fn id(&self) -> EndpointId {
        self.service.endpoint.id()
    }

    fn offer(&self, roles: &[&str]) -> (EndpointId, Offer) {
        (
            self.id(),
            Offer {
                offered_roles: roles.iter().map(|s| s.to_string()).collect(),
                disk_bytes: Some(1 << 30),
                ..Default::default()
            },
        )
    }

    fn original(&self, bytes: &[u8]) -> Segment {
        use owc_store::{CaptureRecord, Part, Store};
        let mut store = Store::open(self.dir.path()).unwrap();
        let mut record = CaptureRecord::new("https://example.com/terms", 1, "crawl-1");
        record.http_status = Some(200);
        record
            .response_headers
            .push(owc_store::header(b"set-cookie", b"a=1"));
        store
            .record_response(
                &Part::whole_site("example.com"),
                record,
                Some(bytes),
                Some(bytes),
            )
            .unwrap();
        Segment::parse(&store.seal().unwrap().unwrap()).unwrap()
    }

    fn attach(&self) -> Result<Arc<CrawlStore>> {
        let store = Arc::new(CrawlStore::new(
            owc_store::Store::open(self.dir.path())?,
            owc_parse::ParseProgram::new("unused", Default::default()),
            owc_store::Readers::new(),
        ));
        self.service.writer.set(Arc::downgrade(&store)).unwrap();
        Ok(store)
    }

    async fn enable_gc(&self) -> Result<()> {
        let cache = transfer::cache(self.dir.path(), Duration::from_millis(100)).await?;
        self.service.cache.set(cache).unwrap();
        Ok(())
    }

    async fn wait_for_collection(&self, segment: Segment) -> Result<()> {
        let cache = self.service.cache.get().unwrap();
        timeout(Duration::from_secs(5), async {
            while cache.has(segment.hash).await.unwrap() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }

    fn sealed(&self) -> Result<Vec<owc_control::SealedFile>> {
        let mut problems = Vec::new();
        let files = self.service.sealed_archives(&mut problems)?;
        ensure!(problems.is_empty(), "{problems:?}");
        Ok(files)
    }

    fn replicas(&self) -> Result<usize> {
        Ok(self
            .sealed()?
            .iter()
            .filter(|f| f.kind == "replica")
            .count())
    }

    fn copies(&self) -> Result<Option<owc_control::Copies>> {
        Ok(self.sealed()?.pop().and_then(|f| f.copies))
    }

    async fn restart(self, network: &Network, lookup: &MemoryLookup) -> Self {
        let key = self.service.endpoint.secret_key().clone();
        self.router.shutdown().await.unwrap();
        Self::open(network, lookup, self.dir, key).await
    }
}

#[tokio::test]
async fn a_refusal_a_lost_reply_and_a_missing_index_do_not_create_phantom_copies() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let mut bytes = vec![0; 128 * 1024 + 1];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
    let segment = a.original(&bytes);
    let original = segment.path(a.dir.path(), "archive");
    let bytes = fs::read(&original)?;
    let replica = segment.path(b.dir.path(), "replicas");
    let index = segment.index(c.dir.path());
    let offers = [a.offer(&[ARCHIVE]), b.offer(&[ARCHIVE]), c.offer(&[INDEX])].into();
    let limits = b.dir.path().join("offer.json");
    fs::write(&limits, r#"{"disk_bytes":1}"#)?;
    let status = a.service.maintain(&offers, 0).await?;
    assert_eq!(status.under_replicated, 1);
    assert!(!replica.exists());
    assert_eq!(disk::read::<Statements>(&index)?.len(), 1);
    fs::write(&limits, r#"{"offered_roles":["storage:index"]}"#)?;
    assert_eq!(a.service.maintain(&offers, 1).await?.under_replicated, 1);
    assert!(!replica.exists());
    fs::remove_file(&limits)?;
    let outsider = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    assert!(
        outsider
            .service
            .ask(c.id().into(), Request::Routes)
            .await
            .is_err()
    );
    let wrong = Segment {
        day: segment.day.succ_opt().unwrap(),
        ..segment
    };
    let claims = [(a.id(), a.service.statement(segment, true))].into();
    assert!(c.service.index(wrong, claims).is_err());
    let keep = || {
        Request::Keep(
            segment,
            bytes.len() as u64,
            [(a.id(), a.service.statement(segment, true))].into(),
            [(c.id(), c.service.endpoint.addr())].into(),
        )
    };
    a.enable_gc().await?;
    a.service.ask(b.id().into(), keep()).await?;
    assert_eq!(fs::read(&replica)?, bytes);
    let before = disk::Stamp::read(&replica)?;
    assert_eq!(disk::read::<Statements>(&index)?.len(), 1);
    assert_eq!(a.service.maintain(&offers, 2).await?.protected, 1);
    assert_eq!(before, disk::Stamp::read(&replica)?);
    assert_eq!(disk::read::<Statements>(&index)?.len(), 2);
    println!(
        "{} blob bytes, {} replica bytes, {} daily index bytes",
        bytes.len(),
        replica.metadata()?.len(),
        index.metadata()?.len()
    );
    assert!(!segment.path(c.dir.path(), "replicas").exists());
    a.wait_for_collection(segment).await?;
    assert_eq!(fs::read(original)?, bytes);
    fs::write(c.dir.path().join("offer.json"), r#"{"offered_roles":[]}"#)?;
    let replacement = [a.offer(&[ARCHIVE, INDEX]), b.offer(&[ARCHIVE])].into();
    assert_eq!(a.service.maintain(&replacement, 3).await?.unknown, 1);
    assert!(!segment.index(a.dir.path()).exists());
    let a = a.restart(&net, &lookup).await;
    assert_eq!(a.service.maintain(&replacement, 86402).await?.unknown, 1);
    assert_eq!(a.service.maintain(&replacement, 86403).await?.protected, 1);
    assert_eq!(
        disk::read::<Statements>(&segment.index(a.dir.path()))?.len(),
        2
    );
    let b = b.restart(&net, &lookup).await;
    assert!(b.service.local(segment, true).await.is_ok());
    fs::write(replica, vec![0; bytes.len()])?;
    assert!(b.service.local(segment, true).await.is_err());
    Ok(())
}

#[tokio::test]
async fn the_survivor_waits_for_a_returning_holder_then_repairs_without_the_starter() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let segment = a.original(b"original bytes");
    let spare = segment.path(c.dir.path(), "replicas");
    let offered = |a: &Peer| [a.offer(&[INDEX, ARCHIVE]), b.offer(&[INDEX, ARCHIVE])].into();
    assert_eq!(a.copies()?, None);
    assert_eq!(a.service.maintain(&offered(&a), 0).await?.protected, 1);
    let confirmed = |confirmed, unknown| Some(owc_control::Copies { confirmed, unknown });
    assert_eq!(a.copies()?, confirmed(2, 0));
    for peer in [&a, &b] {
        assert_eq!(
            disk::read::<Statements>(&segment.index(peer.dir.path()))?.len(),
            2
        );
    }
    let remaining = [b.offer(&[INDEX, ARCHIVE]), c.offer(&[INDEX, ARCHIVE])].into();
    a.router.shutdown().await.unwrap();
    c.service.maintain(&[b.offer(&[INDEX])].into(), 1).await?;
    let server = c.service.book.lock().unwrap()[&b.id()].clone();
    let Reply::Index(_, known) = c
        .service
        .ask(server, Request::Index(segment, Statements::new()))
        .await?
    else {
        panic!("surviving index did not return holders");
    };
    c.service.verify(segment, &known)?;
    assert_eq!(
        known.keys().copied().collect::<BTreeSet<_>>(),
        [a.id(), b.id()].into()
    );
    let status = b.service.maintain(&remaining, 1).await?;
    assert_eq!(status.offline_copies, 1);
    assert_eq!(status.under_replicated, 1);
    assert_eq!(b.copies()?, confirmed(1, 1));
    assert!(!spare.exists());
    let a = a.restart(&net, &lookup).await;
    let status = b.service.maintain(&offered(&a), 86400).await?;
    assert_eq!(status.offline_copies, 0);
    assert_eq!(status.protected, 1);
    a.router.shutdown().await.unwrap();
    b.service.maintain(&remaining, 86401).await?;
    let b = b.restart(&net, &lookup).await;
    assert_eq!(
        b.service
            .maintain(&remaining, 172800)
            .await?
            .under_replicated,
        1
    );
    assert!(!spare.exists());
    b.enable_gc().await?;
    let status = b.service.maintain(&remaining, 172801).await?;
    assert_eq!(status.protected, 1);
    assert_eq!(status.offline_copies, 0);
    b.wait_for_collection(segment).await?;
    assert_eq!(b.replicas()?, 1);
    assert_eq!(
        fs::read(spare)?,
        fs::read(segment.path(a.dir.path(), "archive"))?
    );
    Ok(())
}

#[tokio::test]
async fn disconnecting_mid_blob_leaves_no_holder_and_the_same_file_can_be_retried() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut bytes = vec![0; 4 << 20];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
    let segment = a.original(&bytes);
    let replica = segment.path(b.dir.path(), "replicas");
    let staging = b.dir.path().join("replicas");
    let offers = [a.offer(&[INDEX, ARCHIVE]), b.offer(&[ARCHIVE])].into();
    let source = Arc::clone(&a.service);
    let transfer = tokio::spawn(async move { source.maintain(&offers, 0).await });
    timeout(Duration::from_secs(15), async {
        loop {
            if disk::files(&staging)
                .unwrap()
                .iter()
                .any(|file| file != &replica && file.metadata().is_ok_and(|m| m.len() > 0))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    a.service.endpoint.close().await;
    assert_eq!(transfer.await??.protected, 0);
    let permit = timeout(Duration::from_secs(5), b.service.write.lock()).await?;
    assert!(disk::files(&staging)?.is_empty());
    assert_eq!(b.service.used(), 0);
    assert_eq!(
        disk::read::<Statements>(&segment.index(a.dir.path()))?.len(),
        1
    );
    drop(permit);
    let a = a.restart(&net, &lookup).await;
    let offers = [a.offer(&[INDEX, ARCHIVE]), b.offer(&[ARCHIVE])].into();
    assert_eq!(a.service.maintain(&offers, 1).await?.protected, 1);
    let mut visits = Vec::new();
    owc_store::read_warc(&replica, |stored, _| {
        visits.push(stored);
        Ok(())
    })?;
    assert_eq!(
        visits,
        owc_store::Store::open(a.dir.path())?
            .captures(&owc_store::Part::whole_site("example.com"))?
    );
    Ok(())
}

#[tokio::test]
async fn only_the_shortfall_goes_to_willing_peers_even_with_three_to_choose_from() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let d = Peer::new(&net, &lookup).await;
    a.original(b"first visit");
    let mut offers = BTreeMap::from([a.offer(&[INDEX, ARCHIVE]), b.offer(&[ARCHIVE])]);
    assert_eq!(a.service.maintain(&offers, 0).await?.protected, 1);
    offers.get_mut(&b.id()).unwrap().disk_bytes = Some(1 << 20);
    offers.extend([c.offer(&[ARCHIVE]), d.offer(&[ARCHIVE])]);
    let next = a.original(b"next visit");
    assert_eq!(a.service.maintain(&offers, 1).await?.protected, 2);
    let copy = next.path(b.dir.path(), "replicas");
    assert!(copy.exists());
    assert_eq!(c.service.used() + d.service.used(), 0);
    assert_eq!(b.service.maintain(&offers, 1).await?.protected, 2);
    let stale = a.service.index(next, Statements::new())?;
    let mut forged = stale[&b.id()].clone();
    forged.stored = false;
    assert!(a.service.index(next, [(b.id(), forged)].into()).is_err());
    let saved = fs::read(&copy)?;
    fs::remove_file(&copy)?;
    assert_eq!(b.service.maintain(&offers, 2).await?.unknown, 1);
    assert!(b.replicas().is_err());
    assert_eq!(a.service.maintain(&offers, 3).await?.protected, 2);
    assert_ne!(c.service.used() == 0, d.service.used() == 0);
    a.service.index(next, stale)?;
    let current = a.service.index(next, Statements::new())?;
    assert!(!current.contains_key(&b.id()));
    assert_eq!(current.len(), 2);
    fs::write(copy, saved)?;
    b.service.maintain(&offers, 4).await?;
    assert!(
        a.service
            .index(next, Statements::new())?
            .contains_key(&b.id())
    );
    Ok(())
}

#[tokio::test]
async fn the_invited_target_counts_the_original_and_two_distinct_replicas() -> Result<()> {
    let net = Network::create(
        None,
        Protection {
            copies: 3.try_into()?,
            ..Default::default()
        },
    )
    .unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let invited = Network::join(&net.invite(&a.service.endpoint)).unwrap();
    let b = Peer::new(&invited, &lookup).await;
    let c = Peer::new(&invited, &lookup).await;
    let segment = a.original(b"one visit");
    let mut offers = BTreeMap::from([a.offer(&[INDEX, ARCHIVE]), b.offer(&[INDEX, ARCHIVE])]);
    assert_eq!(a.service.maintain(&offers, 0).await?.under_replicated, 1);
    assert_eq!(b.service.maintain(&offers, 1).await?.under_replicated, 1);
    let (id, offer) = c.offer(&[ARCHIVE]);
    offers.insert(id, offer);
    assert_eq!(b.service.maintain(&offers, 2).await?.protected, 1);
    assert_eq!(a.service.maintain(&offers, 3).await?.protected, 1);
    assert_eq!(
        disk::read::<Statements>(&segment.index(a.dir.path()))?.len(),
        3
    );
    assert_eq!(b.replicas()?, 1);
    assert_eq!(c.replicas()?, 1);
    Ok(())
}

#[tokio::test]
async fn exhausting_the_receiving_allowance_does_not_shrink_local_archives() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    for cap in [0, 1234] {
        fs::write(
            peer.dir.path().join("offer.json"),
            format!(r#"{{"disk_bytes":{cap}}}"#),
        )?;
        peer.service.reserve(cap)?.commit(cap);
        assert!(!peer.service.allows(ARCHIVE, 1));
        assert!(peer.service.resources().1.is_some_and(|bytes| bytes > cap));
    }
    Ok(())
}

#[tokio::test]
async fn losing_both_indexes_does_not_delay_a_first_copy_or_prevent_rebuilding() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let segment = a.original(b"only copy");
    let before = [a.offer(&[ARCHIVE]), b.offer(&[INDEX]), c.offer(&[INDEX])].into();
    assert_eq!(a.service.maintain(&before, 0).await?.under_replicated, 1);
    for index in [&b, &c] {
        assert!(segment.index(index.dir.path()).exists());
        index.router.shutdown().await?;
    }
    let d = Peer::new(&net, &lookup).await;
    let after = [a.offer(&[ARCHIVE]), d.offer(&[ARCHIVE, INDEX])].into();
    assert_eq!(a.service.maintain(&after, 1).await?.unknown, 1);
    assert_eq!(d.replicas()?, 1);
    assert!(!segment.index(d.dir.path()).exists());
    assert_eq!(a.service.maintain(&after, 86401).await?.protected, 1);
    let known: Statements = disk::read(&segment.index(d.dir.path()))?;
    assert_eq!(
        known.keys().copied().collect::<BTreeSet<_>>(),
        [a.id(), d.id()].into()
    );
    Ok(())
}

#[tokio::test]
async fn a_new_check_keeps_recent_results_visible_while_waiting_for_a_peer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let offers = [a.offer(&[ARCHIVE, INDEX]), b.offer(&[ARCHIVE])].into();
    a.original(b"first");
    a.service.open.store(true, Ordering::Relaxed);
    let mut first = std::pin::pin!(a.service.maintain(&offers, 0));
    assert!(futures::poll!(&mut first).is_pending());
    let status = a.service.status(tokio::time::Instant::now()).unwrap();
    assert_eq!(status.unknown, 1);
    assert_eq!(status.open, 1);
    assert_eq!(first.await?.protected, 1);
    a.service.open.store(false, Ordering::Relaxed);
    a.original(b"second");
    a.service.new_segment();
    let mut next = std::pin::pin!(a.service.maintain(&offers, 1));
    assert!(futures::poll!(&mut next).is_pending());
    let status = a.service.status(tokio::time::Instant::now()).unwrap();
    assert_eq!(status.protected, 1);
    assert_eq!(status.unknown, 1);
    let expired = a
        .service
        .status(tokio::time::Instant::now() + Duration::from_secs(180))
        .unwrap();
    assert_eq!(expired.protected, 0);
    assert_eq!(expired.unknown, 2);
    assert_eq!(next.await?.protected, 2);
    Ok(())
}

#[tokio::test]
async fn a_busy_writer_times_out_without_reporting_the_visit_missing() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let _writer = peer.attach()?;
    let service = &peer.service;
    let _busy = service.admit(ARCHIVE, 8192).await.unwrap();
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let (admission, check) = timeout(Duration::from_secs(6), async {
        tokio::join!(
            service.admit(ARCHIVE, 8192),
            service.confirm(peer.id(), "example.com".into(), [0; 32])
        )
    })
    .await?;
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert!(admission.is_none());
    assert!(check.is_err());
    Ok(())
}

#[tokio::test]
async fn interrupted_and_damaged_visits_do_not_commit_and_a_lost_reply_survives_restart()
-> Result<()> {
    use owc_crawl::archival::WriteResult;
    use owc_store::{CaptureRecord, Store};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = b.attach()?;
    fs::write(
        a.dir.path().join("peer.key"),
        a.service.endpoint.secret_key().to_bytes(),
    )?;
    let store = Store::open(a.dir.path())?;
    let mut record = CaptureRecord::new("https://example.com/terms", 1, "one");
    record.fetch_country = Some(("FI".into(), "operator".into()));
    record.http_status = Some(200);
    record.requested_url = "https://example.com/terms#policy".into();
    record.format = Some("html".into());
    record.response_headers = vec![
        owc_store::header(b"content-encoding", b"gzip"),
        owc_store::header(b"set-cookie", b"a=1"),
        owc_store::header(b"set-cookie", b"b=2"),
    ];
    let body = [
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 179, 201, 48, 178, 115, 78, 204, 75, 78, 205, 201, 73,
        44, 201, 204, 207, 179, 209, 7, 10, 0, 0, 38, 208, 147, 116, 21, 0, 0, 0,
    ];
    let text = b"<h2>Cancellation</h2>";
    let visit = store.prepare(record, Some(&body), Some(text))?;
    let request = || Request::Capture(visit.encoded().len(), body.len());
    let limits = b.dir.path().join("offer.json");
    for setting in [
        r#"{"offered_roles":[]}"#,
        r#"{"disk_bytes":1}"#,
        r#"{"memory_bytes":0}"#,
    ] {
        fs::write(&limits, setting)?;
        assert!(matches!(
            a.service.ask(b.id().into(), request()).await?,
            Reply::Refused
        ));
    }
    fs::remove_file(limits)?;
    assert!(matches!(
        a.service
            .ask(b.id().into(), Request::Capture(1, usize::MAX))
            .await?,
        Reply::Refused
    ));
    {
        let (conn, mut ready) = a.service.begin(b.id().into(), &request()).await?;
        assert!(matches!(
            serde_json::from_slice(&ready.read_to_end(256).await?)?,
            Reply::Ready
        ));
        let mut check = std::pin::pin!(b.service.confirm(a.id(), "example.com".into(), visit.id()));
        assert!(futures::poll!(&mut check).is_pending());
        let (mut tx, _rx) = conn.open_bi().await?;
        tx.write_all(visit.signature()).await?;
        tx.reset(1u8.into())?;
        assert!(matches!(
            timeout(Duration::from_secs(5), check).await??,
            Reply::Missing
        ));
    }
    let mut damaged = body;
    damaged[4] ^= 1;
    for payload in [&body[..2], &damaged, &body] {
        let (conn, mut ready) = a.service.begin(b.id().into(), &request()).await?;
        assert!(matches!(
            serde_json::from_slice(&ready.read_to_end(256).await?)?,
            Reply::Ready
        ));
        let (mut tx, mut rx) = conn.open_bi().await?;
        tx.write_all(visit.signature()).await?;
        tx.write_all(visit.encoded()).await?;
        tx.write_all(payload).await?;
        tx.finish()?;
        if payload != body {
            assert!(matches!(
                serde_json::from_slice(&rx.read_to_end(256).await?)?,
                Reply::Refused
            ));
            assert_eq!(writer.with_store(|s| s.verify())?, 0);
        } else {
            let _permit = timeout(Duration::from_secs(5), b.service.write.lock()).await?;
            assert_eq!(writer.with_store(|s| s.verify())?, 1);
            drop(rx);
        }
    }
    let charged = b.service.used();
    assert!(charged > 0);
    drop(writer);
    let b = b.restart(&net, &lookup).await;
    let writer = b.attach()?;
    assert_eq!(charged, b.service.used());
    let check = Request::Confirm("example.com".into(), visit.id());
    assert!(
        matches!(a.service.ask(b.id().into(), check).await?, Reply::Saved(id) if id == visit.id())
    );
    assert_eq!(
        a.service.send_capture(b.id().into(), &visit).await,
        WriteResult::Confirmed
    );
    assert_eq!(charged, b.service.used());
    let path = writer.with_store(|store| store.seal())?.unwrap();
    let mut visits = Vec::new();
    owc_store::read_warc(&path, |stored, _| {
        visits.push(stored);
        Ok(())
    })?;
    assert_eq!(visits.len(), 1);
    assert_eq!(visits[0].record, *visit.record());
    assert_eq!(&visits[0].signature, visit.signature());
    assert_eq!(visits[0].document.as_deref(), Some(text.as_slice()));
    Ok(())
}

#[tokio::test]
async fn one_middle_visit_survives_a_lost_publication_and_a_change_of_holder() -> Result<()> {
    use owc_store::{CaptureRecord, Part, header};

    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let writer = Peer::new(&net, &lookup).await;
    let replica = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let small = Peer::new(&net, &lookup).await;
    fs::write(
        small.dir.path().join("offer.json"),
        r#"{"offered_roles":[],"disk_bytes":0,"memory_bytes":65536}"#,
    )?;
    fs::write(
        index.dir.path().join("offer.json"),
        r#"{"offered_roles":["storage:index"],"disk_bytes":4096}"#,
    )?;
    let store = writer.attach()?;
    let mut noise = vec![0; 1 << 20];
    blake3::Hasher::new().finalize_xof().fill(&mut noise);
    let terms = Part::whole_site("example.com");
    let (first, wanted, last) = store.with_store(|s| -> Result<_> {
        let mut record = CaptureRecord::new("https://another.test/", 1, "crawl-a");
        record.http_status = Some(200);
        let first = s.record_response(
            &Part::whole_site("another.test"),
            record,
            Some(&noise),
            None,
        )?;
        let mut record = CaptureRecord::new("https://example.com/terms", 2, "crawl-b");
        record.http_status = Some(200);
        record.request_headers.push(header(b"accept", b"*/*"));
        record
            .response_headers
            .extend([header(b"set-cookie", b"a=1"), header(b"set-cookie", b"b=2")]);
        record.fetch_country = Some(("FI".into(), "dbip-country-lite".into()));
        let wanted = s.record_response(
            &terms,
            record.clone(),
            Some(b"old terms"),
            Some(b"old terms"),
        )?;
        record.observed_at = 3;
        record.crawl = "crawl-c".into();
        let last = s.record_response(&terms, record, Some(&noise), None)?;
        Ok((first, wanted, last))
    })?;
    let id = wanted.capture_id;
    assert_eq!(
        writer
            .service
            .visit(id, false)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitPending
    );
    let evidence = store.with_store(|s| s.captures(&terms))?.remove(0);
    let path = store.with_store(|s| s.seal())?.unwrap();
    let segment = Segment::parse(&path).unwrap();
    assert_ne!(segment.day, NaiveDate::from_epoch_days(0).unwrap());
    let archive = fs::read(&path)?;
    let offers = [
        writer.offer(&[ARCHIVE]),
        replica.offer(&[ARCHIVE]),
        index.offer(&[INDEX]),
    ]
    .into();
    assert_eq!(writer.service.maintain(&offers, 0).await?.protected, 1);
    let local = writer.service.visit(id, true).await.unwrap();
    assert_eq!(local.chunk_bytes, 0);
    assert_eq!(
        local.warc,
        archive[first.warc_bytes as usize..(first.warc_bytes + wanted.warc_bytes) as usize]
    );
    assert_eq!(owc_store::verify_visit(&local.warc, id)?, evidence);
    assert_eq!(
        writer
            .service
            .visit([0; 32], true)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitMissing
    );
    assert!(index.service.used() <= 4096);
    let copy = segment.path(replica.dir.path(), "replicas");
    assert_eq!(fs::read(&copy)?, archive);
    drop(store);
    writer.router.shutdown().await?;
    replica.router.shutdown().await?;
    let recovered = Peer::new(&net, &lookup).await;
    let restored = segment.path(recovered.dir.path(), "replicas");
    fs::create_dir_all(restored.parent().unwrap())?;
    fs::copy(copy, &restored)?;
    let recovered = recovered.restart(&net, &lookup).await;
    let mut roots = maintain::Offers::from([index.offer(&[INDEX])]);
    small.service.maintain(&roots, 1).await?;
    assert_eq!(
        small
            .service
            .visit(id, false)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitUnavailable
    );
    fs::write(
        index.dir.path().join("offer.json"),
        r#"{"offered_roles":["storage:index"]}"#,
    )?;
    recovered.service.maintain(&roots, 2).await?;
    let pointer = index.service.lookup(id).await?.map(|(p, _)| p).unwrap();
    assert_eq!(
        pointer,
        Pointer {
            segment,
            start: first.warc_bytes,
            length: wanted.warc_bytes
        }
    );
    assert_ne!(
        index
            .service
            .lookup(last.capture_id)
            .await?
            .map(|(p, _)| p)
            .unwrap(),
        pointer
    );
    let index_bytes = index.dir.path().join(index::DATABASE).metadata()?.len();
    recovered.service.maintain(&roots, 3602).await?;
    assert_eq!(
        index.service.lookup(id).await?.map(|(p, _)| p),
        Some(pointer)
    );
    let index = index.restart(&net, &lookup).await;
    fs::write(
        index.dir.path().join("offer.json"),
        r#"{"offered_roles":["storage:index"],"disk_bytes":0}"#,
    )?;
    roots.get_mut(&index.id()).unwrap().disk_bytes = Some(0);
    small.service.maintain(&roots, 3603).await?;
    let remote = small.service.visit(id, false).await.unwrap();
    assert_eq!(local.warc, remote.warc);
    assert!(remote.chunk_bytes >= pointer.length && remote.chunk_bytes < pointer.length + 2048);
    assert!(remote.proof_bytes > 8);
    assert!(remote.chunk_bytes + remote.proof_bytes < archive.len() as u64 / 100);
    println!(
        "{} WARC bytes; {} visit, {} rounding, {} proof/header, {} SQLite bytes for 3 visits",
        archive.len(),
        pointer.length,
        remote.chunk_bytes - pointer.length,
        remote.proof_bytes,
        index_bytes
    );
    assert_eq!(small.service.used(), 0);
    assert!(disk::inventory(small.dir.path())?.is_empty());
    assert!(disk::inventory(index.dir.path())?.is_empty());
    let claims = index.service.index(segment, Statements::new())?;
    assert!(claims.contains_key(&recovered.id()) && !claims.contains_key(&small.id()));
    let large = index
        .service
        .lookup(last.capture_id)
        .await?
        .map(|(p, _)| p)
        .unwrap();
    assert_eq!(
        index
            .service
            .range(recovered.id().into(), large)
            .await?
            .warc,
        archive[large.start as usize..]
    );
    let (conn, _reply) = small
        .service
        .begin(recovered.id().into(), &Request::ReadV1(pointer))
        .await?;
    assert!(
        iroh_blobs::get::request::get_blob(conn, segment.hash)
            .await
            .is_err()
    );
    let outsider = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    assert!(
        outsider
            .service
            .range(recovered.id().into(), pointer)
            .await
            .is_err()
    );
    fs::write(
        recovered.dir.path().join("offer.json"),
        r#"{"offered_roles":[]}"#,
    )?;
    assert!(
        small
            .service
            .range(recovered.id().into(), pointer)
            .await
            .is_err()
    );
    fs::remove_file(recovered.dir.path().join("offer.json"))?;
    fs::remove_file(index.dir.path().join(index::DATABASE))?;
    assert_eq!(
        small
            .service
            .visit(id, false)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitUnavailable
    );
    fs::remove_file(recovered.dir.path().join(index::DATABASE))?;
    recovered
        .service
        .add_spans(
            segment,
            &[Span {
                id: first.capture_id,
                start: 0,
                length: first.warc_bytes,
            }],
            Some(Servers::new()),
        )
        .await?;
    assert_eq!(
        recovered
            .service
            .visit(id, true)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitUnavailable
    );
    recovered.service.maintain(&roots, 3604).await?;
    assert_eq!(recovered.service.visit(id, true).await.unwrap(), local);
    let mut damaged = archive;
    damaged[pointer.start as usize + 40] ^= 1;
    fs::write(&restored, damaged)?;
    assert!(recovered.service.visit(id, true).await.is_err());
    assert!(
        small
            .service
            .range(recovered.id().into(), pointer)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn a_prefix_can_refer_to_a_separate_day_index_but_cannot_choose_the_visit() -> Result<()> {
    use owc_store::{CaptureRecord, Part, Store};

    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let prefix = Peer::new(&net, &lookup).await;
    let day = Peer::new(&net, &lookup).await;
    let client = Peer::new(&net, &lookup).await;
    let mut store = Store::open(holder.dir.path())?;
    let mut save = |time| {
        store.record_response(
            &Part::whole_site("example.com"),
            CaptureRecord::new("https://example.com/terms", time, "crawl"),
            None,
            None,
        )
    };
    let first = save(1)?;
    let other = save(2)?;
    let segment = Segment::parse(&store.seal()?.unwrap()).unwrap();
    let id = first.capture_id;
    holder.service.local(segment, true).await?;
    let server = |peer: &Peer| Servers::from([(peer.id(), peer.service.endpoint.addr())]);
    day.service.index(
        segment,
        [(holder.id(), holder.service.statement(segment, true))].into(),
    )?;
    holder
        .service
        .publish(
            segment,
            &server(&prefix),
            &server(&day),
            &mut routes::Directory::default(),
        )
        .await?;
    assert!(!segment.index(prefix.dir.path()).exists());
    assert!(day.service.lookup(id).await?.map(|(p, _)| p).is_none());
    client.service.routes(server(&prefix))?;
    let good = client.service.visit(id, false).await.unwrap();
    assert_eq!(good.warc.len() as u64, first.warc_bytes);
    let latest = Peer::new(&net, &lookup).await;
    let copy = segment.path(latest.dir.path(), "replicas");
    fs::create_dir_all(copy.parent().unwrap())?;
    fs::copy(segment.path(holder.dir.path(), "archive"), copy)?;
    day.service.index(
        segment,
        [(latest.id(), latest.service.statement(segment, true))].into(),
    )?;
    fs::write(
        latest.dir.path().join("offer.json"),
        r#"{"offered_roles":[]}"#,
    )?;
    let mut withdrawn = Vec::new();
    for _ in 0..3 {
        let peer = Peer::new(&net, &lookup).await;
        day.service.index(
            segment,
            [(peer.id(), peer.service.statement(segment, true))].into(),
        )?;
        fs::write(
            peer.dir.path().join("offer.json"),
            r#"{"offered_roles":[]}"#,
        )?;
        withdrawn.push(peer);
    }
    assert_eq!(client.service.visit(id, false).await.unwrap(), good);
    fs::write(
        holder.dir.path().join("offer.json"),
        r#"{"offered_roles":[]}"#,
    )?;
    assert_eq!(
        client
            .service
            .visit(id, false)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::VisitUnavailable
    );
    latest.service.routes(server(&prefix))?;
    let from_disk = latest.service.visit(id, false).await.unwrap();
    assert_eq!(from_disk.chunk_bytes, 0);
    assert_eq!(from_disk.warc, good.warc);
    fs::remove_file(holder.dir.path().join("offer.json"))?;
    let db = rusqlite::Connection::open(prefix.dir.path().join(index::DATABASE))?;
    for (start, length) in [
        (1, first.warc_bytes - 1),
        (first.warc_bytes, other.warc_bytes),
        (0, first.warc_bytes + other.warc_bytes),
    ] {
        db.execute(
            "UPDATE visits SET start = ?, length = ? WHERE id = ?",
            rusqlite::params![start, length, id],
        )?;
        assert_eq!(
            client
                .service
                .visit(id, false)
                .await
                .unwrap_err()
                .error_code(),
            ErrorCode::VisitUnavailable
        );
    }
    let bad = Pointer {
        segment,
        start: u64::MAX,
        length: 1,
    };
    assert!(bad.end().is_err());
    let large = Pointer {
        start: 0,
        length: 20 << 20,
        ..bad
    };
    assert!(large.deadline() > Duration::from_secs(large.length / 250_000));
    assert!(
        Pointer {
            start: 0,
            length: owc_store::MAX_VISIT + 1,
            ..bad
        }
        .end()
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn prefix_placement_survives_a_refusal_without_copying_every_id_to_every_index() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let mut peers = Vec::new();
    let mut roots = Servers::new();
    for _ in 0..4 {
        let peer = Peer::new(&net, &lookup).await;
        roots.insert(peer.id(), peer.service.endpoint.addr());
        peers.push(peer);
    }
    fs::write(
        peers[0].dir.path().join("offer.json"),
        r#"{"offered_roles":["storage:index"],"disk_bytes":0}"#,
    )?;
    let segment = Segment {
        day: NaiveDate::from_epoch_days(1).unwrap(),
        hash: Hash::new("synthetic placement sample"),
    };
    let count = 16_384;
    let spans: Vec<_> = (0..count)
        .map(|i: u64| Span {
            id: *blake3::hash(&i.to_be_bytes()).as_bytes(),
            start: i * 1000,
            length: 1000,
        })
        .collect();
    holder.service.add_spans(segment, &spans, None).await?;
    let sent = holder
        .service
        .publish(
            segment,
            &roots,
            &Servers::new(),
            &mut routes::Directory::default(),
        )
        .await?;
    assert!(sent > 0);
    assert_eq!(peers[0].service.used(), 0);
    let mut copies = BTreeMap::new();
    let mut bytes = 0;
    for peer in &peers[1..] {
        let path = peer.dir.path().join(index::DATABASE);
        let db = rusqlite::Connection::open(&path)?;
        let mut query = db.prepare("SELECT id FROM visits")?;
        let mut n = 0;
        for id in query.query_map([], |r| r.get::<_, [u8; 32]>(0))? {
            *copies.entry(id?).or_insert(0) += 1;
            n += 1;
        }
        assert!(n > 0 && n < count);
        assert_eq!(peer.service.used(), path.metadata()?.len());
        bytes += path.metadata()?.len();
    }
    assert_eq!(copies.len() as u64, count);
    assert!(spans.iter().all(|span| copies[&span.id] == INDEX_COPIES));
    let holder = holder.restart(&net, &lookup).await;
    let restarted = peers.remove(1).restart(&net, &lookup).await;
    roots.insert(restarted.id(), restarted.service.endpoint.addr());
    let replay = holder
        .service
        .publish(
            segment,
            &roots,
            &Servers::new(),
            &mut routes::Directory::default(),
        )
        .await?;
    assert_eq!(replay, 0);
    fs::remove_file(restarted.dir.path().join(index::DATABASE))?;
    let rebuilt = holder
        .service
        .publish(
            segment,
            &roots,
            &Servers::new(),
            &mut routes::Directory::default(),
        )
        .await?;
    assert!(rebuilt > 0 && rebuilt < sent);
    println!(
        "span payload bytes: {sent} initially, {replay} after restart, {rebuilt} after losing one index"
    );
    roots.remove(&peers[0].id());
    let high = roots.keys().filter(|id| id.as_bytes()[0] >= 128).count() >= 2;
    let wanted = spans
        .iter()
        .find(|span| (span.id[0] >= 128) == high)
        .unwrap();
    while roots.len() < 100 {
        let id = SecretKey::generate().public();
        if (id.as_bytes()[0] >= 128) != high {
            roots.insert(id, id.into());
        }
    }
    let client = Peer::new(&net, &lookup).await;
    client.service.routes(roots)?;
    let hits = client
        .service
        .search(Key::CaptureV1(wanted.id), Servers::new())
        .await;
    assert_eq!(hits.len(), INDEX_COPIES);
    for hit in hits {
        assert!(
            matches!(hit, routes::Hit::Visit(p, _) if p.start == wanted.start && p.segment == segment)
        );
    }
    assert!(client.service.unreachable.lock().unwrap().is_empty());
    println!(
        "{count} local pointers: {} bytes; {} remote copies across 3 databases: {bytes} bytes",
        holder.service.used(),
        count * 2
    );
    Ok(())
}

#[test]
fn index_contacts_and_referrals_stay_bounded_as_prefixes_split() {
    let mut roots = Servers::new();
    for _ in 0..1000 {
        let id = SecretKey::generate().public();
        roots.insert(id, id.into());
    }
    let own = SecretKey::generate().public();
    let book = routes::bounded(own, roots);
    assert_eq!(book.len(), routes::MAX_ROOTS);
    for id in book.keys() {
        let contacts = Key::CaptureV1(*id.as_bytes()).closest(&book);
        assert_eq!(contacts.len(), routes::FANOUT);
        assert_eq!(contacts[0], *id);
    }
    let low = Key::CaptureV1([0; 32]).closest(&book);
    let high = Key::CaptureV1([255; 32]).closest(&book);
    assert!(low.iter().all(|id| !high.contains(id)));
}

#[tokio::test]
async fn publication_follows_prefix_referrals_and_forgets_a_departed_root() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let entry = Peer::new(&net, &lookup).await;
    let retired = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let segment = holder.original(b"terms");
    let mut id = [0; 32];
    owc_store::read_warc(&segment.path(holder.dir.path(), "archive"), |s, _| {
        id = s.capture_id;
        Ok(())
    })?;
    let addr = |p: &Peer| (p.id(), p.service.endpoint.addr());
    let first = [
        holder.offer(&[ARCHIVE]),
        entry.offer(&[INDEX]),
        retired.offer(&[INDEX]),
    ]
    .into();
    holder.service.maintain(&first, 1).await?;
    retired.router.shutdown().await?;
    let remaining = [holder.offer(&[ARCHIVE]), entry.offer(&[INDEX])].into();
    holder.service.maintain(&remaining, 2).await?;
    assert!(
        !holder
            .service
            .book
            .lock()
            .unwrap()
            .contains_key(&retired.id())
    );
    let mut keys = (0..100).map(|_| SecretKey::generate()).collect::<Vec<_>>();
    keys.sort_by_key(|k| {
        u64::from_be_bytes(*k.public().as_bytes().first_chunk().unwrap())
            ^ u64::from_be_bytes(*id.first_chunk().unwrap())
    });
    let mut peers = Vec::new();
    for key in keys.drain(..5) {
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let roots = peers.iter().map(addr).collect::<Servers>();
    peers[4].service.routes(roots.clone())?;
    holder
        .service
        .publish(
            segment,
            &[addr(&peers[4])].into(),
            &[addr(&entry)].into(),
            &mut routes::Directory::default(),
        )
        .await?;
    for p in &peers[..2] {
        assert!(p.service.lookup(id).await?.map(|(p, _)| p).is_some());
        p.service.book.lock().unwrap().clear();
    }
    let mut other = roots;
    other.extend(
        keys.into_iter()
            .map(|key| (key.public(), key.public().into())),
    );
    reader.service.routes(other)?;
    let visit = reader.service.visit(id, false).await.unwrap();
    assert_eq!(
        owc_store::verify_visit(&visit.warc, id)?
            .document
            .as_deref(),
        Some(b"terms".as_slice())
    );
    assert!(reader.service.unreachable.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_failed_seal_or_new_unindexed_file_cannot_confirm_a_miss() -> Result<()> {
    use owc_store::{CaptureRecord, Part};
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let service = &peer.service;
    let writer = peer.attach()?;
    let offers = maintain::Offers::new();
    service.maintain(&offers, 0).await?;
    let save = |time| {
        writer.with_store(|store| {
            store.record_response(
                &Part::whole_site("example.com"),
                CaptureRecord::new("https://example.com/terms", time, "one"),
                None,
                None,
            )
        })
    };
    let first = save(1)?.capture_id;
    writer.with_store(|s| s.seal())?;
    service.new_segment();
    assert_eq!(
        service.visit(first, true).await.unwrap_err().error_code(),
        ErrorCode::VisitUnavailable
    );
    service.maintain(&offers, 1).await?;
    assert!(service.visit(first, true).await.is_ok());
    let second = save(2)?.capture_id;
    fs::rename(
        peer.dir.path().join("archive"),
        peer.dir.path().join("moved"),
    )?;
    assert!(writer.with_store(|s| s.seal()).is_err());
    assert!(writer.is_broken());
    assert_eq!(
        service.visit(second, true).await.unwrap_err().error_code(),
        ErrorCode::VisitUnavailable
    );
    drop(writer);
    assert_eq!(
        service.visit(second, true).await.unwrap_err().error_code(),
        ErrorCode::VisitUnavailable
    );
    Ok(())
}

#[tokio::test]
async fn checking_and_publishing_are_independent_of_a_replica_transfer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let busy = Peer::new(&net, &lookup).await;
    let local = busy.original(b"already present");
    let before = disk::stored(busy.dir.path())?;
    let other = holder.original(b"new visit");
    holder.service.local(other, true).await?;
    let _transfer = busy.service.write.lock().await;
    let checked = timeout(
        Duration::from_secs(3),
        holder.service.ask(busy.id().into(), Request::Check(local)),
    )
    .await??;
    assert!(matches!(checked, Reply::State(s) if s.stored));
    let roots = [(busy.id(), busy.service.endpoint.addr())].into();
    holder
        .service
        .publish(
            other,
            &roots,
            &Servers::new(),
            &mut routes::Directory::default(),
        )
        .await?;
    assert_eq!(busy.service.used(), disk::stored(busy.dir.path())? - before);
    Ok(())
}

#[tokio::test]
async fn a_full_index_keeps_the_verified_stamp_and_retries_when_space_returns() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let segment = peer.original(b"already verified");
    let service = &peer.service;
    let settings = peer.dir.path().join("offer.json");
    fs::write(&settings, r#"{"disk_bytes":0}"#)?;
    service.maintain(&maintain::Offers::new(), 0).await?;
    assert!(service.checked.lock().unwrap().contains_key(&segment));
    assert!(!peer.dir.path().join(index::DATABASE).exists());
    let cached = || {
        Arc::clone(
            &service.checked.lock().unwrap()[&segment]
                .pending
                .as_ref()
                .unwrap()
                .0,
        )
    };
    let spans = cached();
    service.maintain(&maintain::Offers::new(), 60).await?;
    assert!(Arc::ptr_eq(&spans, &cached()));
    fs::write(&settings, r#"{"disk_bytes":65536}"#)?;
    let reserved = service.reserve(65536)?;
    service.maintain(&maintain::Offers::new(), 120).await?;
    assert!(!peer.dir.path().join(index::DATABASE).exists());
    drop(reserved);
    service.maintain(&maintain::Offers::new(), 180).await?;
    assert!(peer.dir.path().join(index::DATABASE).is_file());
    Ok(())
}

#[tokio::test]
async fn a_member_cannot_replace_an_existing_pointer_by_reannouncing_the_id() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let segment = peer.original(b"original");
    let mut span = Span {
        id: [0; 32],
        start: 0,
        length: 0,
    };
    segment.check(&segment.path(peer.dir.path(), "archive"), |s| span = s)?;
    peer.service
        .add_spans(segment, &[span], Some(Servers::new()))
        .await?;
    let forged = Span { start: 1, ..span };
    assert!(
        peer.service
            .add_spans(segment, &[forged], Some(Servers::new()))
            .await
            .is_err()
    );
    assert_eq!(peer.service.lookup(span.id).await?.unwrap().0.start, 0);
    Ok(())
}

#[tokio::test]
async fn a_full_batch_can_outlast_the_handshake_but_must_match_its_digest() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let segment = holder.original(b"terms");
    let spans = (0..index::BATCH)
        .map(|i| Span {
            id: *blake3::hash(&i.to_be_bytes()).as_bytes(),
            start: (i * 1000) as u64,
            length: 1000,
        })
        .collect::<Vec<_>>();
    let bytes = minicbor::to_vec(&spans)?;
    let request = Request::PublishV1(index::Batch {
        segment,
        claim: holder.service.statement(segment, true),
        days: Servers::new(),
        digest: Hash::new(&bytes),
        length: bytes.len(),
    });
    println!(
        "{} header and {} span bytes for a full batch",
        serde_json::to_vec(&request)?.len(),
        bytes.len()
    );
    let offer = index.dir.path().join("offer.json");
    fs::write(&offer, r#"{"disk_bytes":0}"#)?;
    let handshake = async || {
        let (_conn, mut rx) = holder
            .service
            .begin(index.service.endpoint.addr(), &request)
            .await?;
        Ok::<Reply, anyhow::Error>(serde_json::from_slice(&rx.read_to_end(256).await?)?)
    };
    assert!(matches!(handshake().await?, Reply::Refused));
    fs::remove_file(&offer)?;
    for damaged in [true, false] {
        let (conn, mut rx) = holder
            .service
            .begin(index.service.endpoint.addr(), &request)
            .await?;
        assert!(matches!(
            serde_json::from_slice(&rx.read_to_end(256).await?)?,
            Reply::Ready
        ));
        let (mut tx, mut rx) = conn.open_bi().await?;
        let mut data = bytes.clone();
        if damaged {
            data[10] ^= 1;
        }
        tx.write_all(&data[..1]).await?;
        tokio::time::pause();
        tokio::time::advance(protocol::HANDSHAKE + Duration::from_secs(1)).await;
        tokio::time::resume();
        tx.write_all(&data[1..]).await?;
        tx.finish()?;
        let reply = rx.read_to_end(256).await;
        if damaged {
            assert!(reply.is_err());
        } else {
            assert!(matches!(serde_json::from_slice(&reply?)?, Reply::Published));
        }
        assert_eq!(index.service.lookup(spans[0].id).await?.is_some(), !damaged);
    }
    fs::write(&offer, r#"{"disk_bytes":0}"#)?;
    assert!(matches!(handshake().await?, Reply::Published));
    Ok(())
}

#[tokio::test]
async fn slow_publication_cannot_hold_up_the_next_archive_check() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let offers = || [holder.offer(&[ARCHIVE]), index.offer(&[INDEX])].into();
    let busy = index.service.database.lock().await;
    let first = holder.original(b"first");
    let mut id = [0; 32];
    first.check(&first.path(holder.dir.path(), "archive"), |span| {
        id = span.id
    })?;
    let wait_for = async |count| {
        while !holder
            .service
            .status(tokio::time::Instant::now())
            .is_some_and(|status| status.under_replicated == count)
        {
            tokio::task::yield_now().await;
        }
    };
    let observe = async {
        wait_for(1).await;
        assert!(index.service.lookup(id).await?.is_none());
        holder.original(b"second");
        holder.service.new_segment();
        wait_for(2).await;
        drop(busy);
        while !matches!(index.service.lookup(id).await, Ok(Some(_))) {
            tokio::task::yield_now().await;
        }
        Ok(())
    };
    tokio::select! {
        () = holder.service.run(offers) => unreachable!(),
        result = timeout(Duration::from_secs(3), observe) => result?,
    }
}

#[test]
fn retiring_the_day_book_keeps_contacts_and_requires_a_durable_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let own = SecretKey::generate().public();
    let peer = SecretKey::generate().public();
    let day = NaiveDate::from_epoch_days(1).unwrap();
    let old = dir.path().join("archive-days.json");
    let new = dir.path().join(routes::ROOTS);
    let servers = Servers::from([(peer, peer.into())]);
    disk::save(&old, &BTreeMap::from([(day, servers.clone())]))?;
    fs::create_dir(&new)?;
    assert!(Replication::load_roots(dir.path(), own).is_err());
    assert!(old.exists());
    fs::remove_dir(&new)?;
    assert_eq!(Replication::load_roots(dir.path(), own)?, servers);
    assert!(!old.exists());
    assert_eq!(disk::read::<Servers>(&new)?, servers);
    Ok(())
}
