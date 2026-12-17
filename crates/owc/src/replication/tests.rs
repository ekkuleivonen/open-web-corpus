mod crawling;
mod delivery;
mod fleet_management;
mod permanent;
mod planning;
mod requests;
mod sealed;

use super::*;
use iroh::{SecretKey, address_lookup::memory::MemoryLookup, endpoint::presets, protocol::Router};
use owc_control::Contribution;
use std::{fs, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::time::timeout;

struct Peer {
    service: Arc<Replication>,
    router: Router,
    dir: TempDir,
}

async fn with_board(
    peer: Peer,
    board: &[EndpointId],
    network: &Network,
    lookup: &MemoryLookup,
) -> Result<Peer> {
    fs::write(peer.dir.path().join("ranking"), [])?;
    let peer = peer.restart(network, lookup).await;
    peer.service.keep.as_ref().unwrap().refresh(offers(board));
    Ok(peer)
}

fn offers(board: &[EndpointId]) -> Vec<owc_ranking::Peer<String>> {
    board
        .iter()
        .map(|id| owc_ranking::Peer {
            id: id.to_string(),
            weight: if Some(id) == board.first() {
                1 << 55
            } else {
                1
            },
        })
        .collect()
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

    async fn in_fleet(&self, network: &Network, lookup: &MemoryLookup) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let fleet = owc_keys::FleetSecret::load(self.dir.path())?;
        let key = owc_keys::create(dir.path(), &fleet)?;
        Ok(Self::open(network, lookup, dir, key).await)
    }

    async fn open(network: &Network, lookup: &MemoryLookup, dir: TempDir, key: SecretKey) -> Self {
        let fleets = fleet::Fleets::fixture(dir.path(), network, &key);
        let admission = fleet::Admission::default();
        let endpoint = Endpoint::builder(presets::Minimal)
            .hooks(admission.clone())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .secret_key(key)
            .address_lookup(lookup.clone())
            .bind()
            .await
            .unwrap();
        lookup.add_endpoint_info(endpoint.addr());
        let service =
            Arc::new(Replication::open(dir.path(), network, endpoint.clone(), fleets).unwrap());
        admission.attach(&service);
        let router = Router::builder(endpoint)
            .accept(ALPN, service.clone())
            .accept(management::ALPN, management::Management(service.clone()))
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

    fn contribution(&self, roles: &[&str]) -> (EndpointId, Contribution) {
        (
            self.id(),
            Contribution {
                roles: roles.iter().map(|s| s.to_string()).collect(),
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
    let contributions = [
        a.contribution(&[ARCHIVE]),
        b.contribution(&[ARCHIVE]),
        c.contribution(&[INDEX]),
    ]
    .into();
    let limits = b.dir.path().join("contribution.json");
    fs::write(&limits, r#"{"disk_bytes":1}"#)?;
    let status = a.service.maintain(&contributions, 0).await?;
    assert_eq!(status.under_replicated, 1);
    assert!(!replica.exists());
    assert_eq!(disk::read::<Statements>(&index)?.len(), 1);
    fs::write(&limits, r#"{"roles":["storage:index"]}"#)?;
    assert_eq!(
        a.service
            .maintain(&contributions, 1)
            .await?
            .under_replicated,
        1
    );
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
    let foreign = outsider.original(b"another network");
    let copied = foreign.path(b.dir.path(), "replicas");
    fs::create_dir_all(copied.parent().unwrap())?;
    fs::copy(foreign.path(outsider.dir.path(), "archive"), &copied)?;
    assert!(b.service.local(foreign).await.is_err());
    fs::remove_file(copied)?;
    let wrong = Segment {
        day: segment.day.succ_opt().unwrap(),
        ..segment
    };
    let claims = [(a.id(), a.service.statement(segment, true))].into();
    assert!(c.service.index(wrong, claims).is_err());
    let keep = || {
        Session::Keep(
            segment,
            bytes.len() as u64,
            [(a.id(), a.service.statement(segment, true))].into(),
            [(c.id(), c.service.endpoint.addr())].into(),
        )
    };
    a.enable_gc().await?;
    a.service.exchange(b.id().into(), keep()).await?;
    assert_eq!(fs::read(&replica)?, bytes);
    let before = disk::Stamp::read(&replica)?;
    assert_eq!(disk::read::<Statements>(&index)?.len(), 1);
    assert_eq!(a.service.maintain(&contributions, 2).await?.protected, 1);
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
    fs::write(c.dir.path().join("contribution.json"), r#"{"roles":[]}"#)?;
    let replacement = [
        a.contribution(&[ARCHIVE, INDEX]),
        b.contribution(&[ARCHIVE]),
    ]
    .into();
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
    assert!(b.service.local(segment).await.is_ok());
    fs::write(replica, vec![0; bytes.len()])?;
    assert!(b.service.local(segment).await.is_err());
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
    let contributions = |a: &Peer| {
        [
            a.contribution(&[INDEX, ARCHIVE]),
            b.contribution(&[INDEX, ARCHIVE]),
        ]
        .into()
    };
    assert_eq!(a.copies()?, None);
    assert_eq!(
        a.service.maintain(&contributions(&a), 0).await?.protected,
        1
    );
    let confirmed = |confirmed, unknown| Some(owc_control::Copies { confirmed, unknown });
    assert_eq!(a.copies()?, confirmed(2, 0));
    for peer in [&a, &b] {
        assert_eq!(
            disk::read::<Statements>(&segment.index(peer.dir.path()))?.len(),
            2
        );
    }
    let remaining = [
        b.contribution(&[INDEX, ARCHIVE]),
        c.contribution(&[INDEX, ARCHIVE]),
    ]
    .into();
    a.router.shutdown().await.unwrap();
    c.service
        .maintain(&[b.contribution(&[INDEX])].into(), 1)
        .await?;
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
    let status = b.service.maintain(&contributions(&a), 86400).await?;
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
    let contributions = [
        a.contribution(&[INDEX, ARCHIVE]),
        b.contribution(&[ARCHIVE]),
    ]
    .into();
    let source = Arc::clone(&a.service);
    let transfer = tokio::spawn(async move { source.maintain(&contributions, 0).await });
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
    let contributions = [
        a.contribution(&[INDEX, ARCHIVE]),
        b.contribution(&[ARCHIVE]),
    ]
    .into();
    assert_eq!(a.service.maintain(&contributions, 1).await?.protected, 1);
    let mut captures = Vec::new();
    owc_store::read_warc(&replica, |stored, _| {
        captures.push(stored);
        Ok(())
    })?;
    assert_eq!(
        captures,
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
    a.original(b"first capture");
    let mut contributions = BTreeMap::from([
        a.contribution(&[INDEX, ARCHIVE]),
        b.contribution(&[ARCHIVE]),
    ]);
    assert_eq!(a.service.maintain(&contributions, 0).await?.protected, 1);
    contributions.get_mut(&b.id()).unwrap().disk_bytes = Some(1 << 20);
    contributions.extend([c.contribution(&[ARCHIVE]), d.contribution(&[ARCHIVE])]);
    let next = a.original(b"next capture");
    assert_eq!(a.service.maintain(&contributions, 1).await?.protected, 2);
    let copy = next.path(b.dir.path(), "replicas");
    assert!(copy.exists());
    assert_eq!(c.service.used() + d.service.used(), 0);
    assert_eq!(b.service.maintain(&contributions, 1).await?.protected, 2);
    let stale = a.service.index(next, Statements::new())?;
    let mut forged = stale[&b.id()].clone();
    forged.stored = false;
    assert!(a.service.index(next, [(b.id(), forged)].into()).is_err());
    let saved = fs::read(&copy)?;
    fs::remove_file(&copy)?;
    assert_eq!(b.service.maintain(&contributions, 2).await?.unknown, 1);
    assert!(b.replicas().is_err());
    assert_eq!(a.service.maintain(&contributions, 3).await?.protected, 2);
    assert_ne!(c.service.used() == 0, d.service.used() == 0);
    a.service.index(next, stale)?;
    let current = a.service.index(next, Statements::new())?;
    assert!(!current.contains_key(&b.id()));
    assert_eq!(current.len(), 2);
    fs::write(copy, saved)?;
    b.service.maintain(&contributions, 4).await?;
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
    let invited = Network::join(&net.invite(&a.service.endpoint))
        .unwrap()
        .network;
    let b = Peer::new(&invited, &lookup).await;
    let c = Peer::new(&invited, &lookup).await;
    let segment = a.original(b"one capture");
    let mut contributions = BTreeMap::from([
        a.contribution(&[INDEX, ARCHIVE]),
        b.contribution(&[INDEX, ARCHIVE]),
    ]);
    assert_eq!(
        a.service
            .maintain(&contributions, 0)
            .await?
            .under_replicated,
        1
    );
    assert_eq!(
        b.service
            .maintain(&contributions, 1)
            .await?
            .under_replicated,
        1
    );
    let (id, contribution) = c.contribution(&[ARCHIVE]);
    contributions.insert(id, contribution);
    assert_eq!(b.service.maintain(&contributions, 2).await?.protected, 1);
    assert_eq!(a.service.maintain(&contributions, 3).await?.protected, 1);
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
            peer.dir.path().join("contribution.json"),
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
    let before = [
        a.contribution(&[ARCHIVE]),
        b.contribution(&[INDEX]),
        c.contribution(&[INDEX]),
    ]
    .into();
    assert_eq!(a.service.maintain(&before, 0).await?.under_replicated, 1);
    for index in [&b, &c] {
        assert!(segment.index(index.dir.path()).exists());
        index.router.shutdown().await?;
    }
    let d = Peer::new(&net, &lookup).await;
    let after = [
        a.contribution(&[ARCHIVE]),
        d.contribution(&[ARCHIVE, INDEX]),
    ]
    .into();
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
    let contributions = [
        a.contribution(&[ARCHIVE, INDEX]),
        b.contribution(&[ARCHIVE]),
    ]
    .into();
    a.original(b"first");
    a.service.open.store(1, Ordering::Relaxed);
    let mut first = std::pin::pin!(a.service.maintain(&contributions, 0));
    assert!(futures::poll!(&mut first).is_pending());
    let status = a.service.status(tokio::time::Instant::now()).unwrap();
    assert_eq!(status.unknown, 1);
    assert_eq!(status.open, 1);
    assert_eq!(first.await?.protected, 1);
    a.service.open.store(0, Ordering::Relaxed);
    a.original(b"second");
    a.service.new_segment();
    let mut next = std::pin::pin!(a.service.maintain(&contributions, 1));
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
async fn a_busy_writer_times_out_without_reporting_the_capture_missing() -> Result<()> {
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
async fn interrupted_and_damaged_captures_do_not_commit_and_a_lost_reply_survives_restart()
-> Result<()> {
    use owc_crawl::archival::WriteResult;
    use owc_store::{CaptureRecord, Store};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let writer = b.attach()?;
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
    let capture = store.prepare(record, Some(&body), Some(text))?;
    let request = || Session::Capture(capture.encoded().len(), body.len());
    let limits = b.dir.path().join("contribution.json");
    for setting in [
        r#"{"roles":[]}"#,
        r#"{"disk_bytes":1}"#,
        r#"{"memory_bytes":0}"#,
    ] {
        fs::write(&limits, setting)?;
        assert!(matches!(
            a.service.exchange(b.id().into(), request()).await?,
            Reply::Refused
        ));
    }
    fs::remove_file(limits)?;
    assert!(matches!(
        a.service
            .exchange(b.id().into(), Session::Capture(1, usize::MAX))
            .await?,
        Reply::Refused
    ));
    {
        let (conn, mut ready) = a.service.begin(b.id().into(), &request()).await?;
        assert!(matches!(
            serde_json::from_slice(&ready.read_to_end(256).await?)?,
            Reply::Ready
        ));
        let mut check = std::pin::pin!(b.service.confirm(
            a.id(),
            "example.com".into(),
            capture.id()
        ));
        assert!(futures::poll!(&mut check).is_pending());
        let (mut tx, _rx) = conn.open_bi().await?;
        tx.write_all(capture.signature()).await?;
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
        tx.write_all(capture.signature()).await?;
        tx.write_all(capture.encoded()).await?;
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
    let check = Request::Confirm("example.com".into(), capture.id());
    assert!(
        matches!(a.service.ask(b.id().into(), check).await?, Reply::Saved(id) if id == capture.id())
    );
    assert_eq!(
        a.service.send_capture(b.id().into(), &capture).await,
        WriteResult::Confirmed
    );
    assert_eq!(charged, b.service.used());
    let path = writer.with_store(|store| store.seal())?.unwrap();
    let mut captures = Vec::new();
    owc_store::read_warc(&path, |stored, _| {
        captures.push(stored);
        Ok(())
    })?;
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].record, *capture.record());
    assert_eq!(&captures[0].signature, capture.signature());
    assert_eq!(captures[0].document.as_deref(), Some(text.as_slice()));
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
        let contacts = routes::nearest(routes::prefix(id.as_bytes()), &book, routes::FANOUT);
        assert_eq!(contacts.len(), routes::FANOUT);
        assert_eq!(contacts[0], *id);
    }
    let low = routes::nearest(0, &book, routes::FANOUT);
    let high = routes::nearest(u64::MAX, &book, routes::FANOUT);
    assert!(low.iter().all(|id| !high.contains(id)));
}

#[tokio::test]
async fn a_departed_index_root_is_forgotten() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let entry = Peer::new(&net, &lookup).await;
    let retired = Peer::new(&net, &lookup).await;
    holder.original(b"terms");
    let first = [
        holder.contribution(&[ARCHIVE]),
        entry.contribution(&[INDEX]),
        retired.contribution(&[INDEX]),
    ]
    .into();
    holder.service.maintain(&first, 1).await?;
    retired.router.shutdown().await?;
    let remaining = [
        holder.contribution(&[ARCHIVE]),
        entry.contribution(&[INDEX]),
    ]
    .into();
    holder.service.maintain(&remaining, 2).await?;
    assert!(
        !holder
            .service
            .book
            .lock()
            .unwrap()
            .contains_key(&retired.id())
    );
    Ok(())
}

#[tokio::test]
async fn checking_is_independent_of_a_replica_transfer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let busy = Peer::new(&net, &lookup).await;
    let local = busy.original(b"already present");
    let _transfer = busy.service.write.lock().await;
    let checked = timeout(
        Duration::from_secs(3),
        holder.service.ask(busy.id().into(), Request::Check(local)),
    )
    .await??;
    assert!(matches!(checked, Reply::State(s) if s.stored));
    Ok(())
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

fn written(folder: &std::path::Path) -> String {
    let mut entries = owc_logs::recent(folder, usize::MAX).unwrap_or_default();
    entries.reverse();
    entries.into_iter().map(|entry| entry.line + "\n").collect()
}

#[tokio::test]
async fn mutual_removals_survive_replay_and_restart_and_block_both_directions() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    let observer = Peer::new(&net, &lookup).await;
    a.service.ask(b.id().into(), Request::Routes).await?;
    let a = a.restart(&net, &lookup).await;
    a.service.fleets.remove(b.id())?;
    b.service.fleets.remove(a.id())?;
    for peer in [&a, &b, &a] {
        observer
            .service
            .fleets
            .learn(&peer.service.fleets.removals(), false)?;
    }
    let observer = observer.restart(&net, &lookup).await;
    assert_eq!(observer.service.fleets.removals().len(), 2);
    for peer in [&a, &b] {
        assert!(
            observer
                .service
                .fleets
                .admit(peer.id(), peer.service.fleets.own)
                .is_err()
        );
        assert!(
            observer
                .service
                .ask(peer.id().into(), Request::Routes)
                .await
                .is_err()
        );
        assert!(
            peer.service
                .ask(observer.id().into(), Request::Routes)
                .await
                .is_err()
        );
    }
    Ok(())
}
