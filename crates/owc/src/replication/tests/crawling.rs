use super::*;
use crate::{
    discovery::Discovery,
    parse_program,
    test_server::{OnlyThis, TestLookup, TestServer},
};
use futures::{StreamExt, stream::FuturesUnordered};
use owc_crawl::{CrawlOutcome, CrawlRequest, Ending, Pattern, crawl_shared};
use owc_fetcher::{Fetcher, Lookup, Pace};
use owc_logs::Logs;
use owc_store::{Readers, Store, Stored};
use std::{io, net::SocketAddr, sync::atomic::AtomicUsize};
use tokio::sync::{Barrier, watch};

struct Branches {
    requests: AtomicUsize,
    together: Option<Arc<Barrier>>,
}

impl Lookup for Branches {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        if self.requests.fetch_add(1, Ordering::Relaxed) == 1
            && let Some(barrier) = &self.together
        {
            barrier.wait().await;
        }
        TestLookup::new().lookup(name, port).await
    }
}

struct Member {
    discovery: Arc<Discovery>,
    store: Arc<CrawlStore>,
    fetcher: Arc<Fetcher<Branches, OnlyThis>>,
    dir: TempDir,
}

impl Member {
    async fn new(
        network: &Network,
        lookup: &MemoryLookup,
        server: &TestServer,
        starter: bool,
        together: Option<Arc<Barrier>>,
        pace: Pace,
    ) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let builder = Endpoint::builder(presets::Minimal).address_lookup(lookup.clone());
        let fetcher = Arc::new(Fetcher::with(
            Branches {
                requests: AtomicUsize::new(usize::from(!starter)),
                together,
            },
            OnlyThis(server.address()),
            Default::default(),
            pace,
        ));
        let member = Self::open(network, builder, dir, fetcher).await?;
        lookup.add_endpoint_info(member.service().endpoint.addr());
        Ok(member)
    }

    async fn open(
        network: &Network,
        builder: iroh::endpoint::Builder,
        dir: TempDir,
        fetcher: Arc<Fetcher<Branches, OnlyThis>>,
    ) -> Result<Self> {
        let network = Network {
            topic: network.topic,
            protection: network.protection,
            name: None,
            bootstrap: network.bootstrap.clone(),
        };
        let discovery = Arc::new(
            Discovery::with_builder(dir.path(), network, builder)
                .await
                .unwrap(),
        );
        let store = Arc::new(
            CrawlStore::new(
                Store::open(dir.path())?,
                parse_program::parse_program(Default::default()),
                Readers::new(),
            )
            .with_network(discovery.clone()),
        );
        let service = &discovery.replication;
        assert!(
            service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        service.writer.set(Arc::downgrade(&store)).unwrap();
        service.enable_crawling(fetcher.clone(), Logs::default());
        Ok(Self {
            discovery,
            store,
            fetcher,
            dir,
        })
    }

    fn service(&self) -> &Replication {
        &self.discovery.replication
    }

    fn id(&self) -> EndpointId {
        self.service().endpoint.id()
    }

    fn set_contribution(&self, other: &Self, roles: &[&str]) {
        self.service().neighbours.lock().unwrap().set_contribution(
            other.id(),
            Contribution {
                roles: roles.iter().map(|r| r.to_string()).collect(),
                memory_bytes: Some(2 << 30),
                cpu_millicores: Some(1000),
                disk_bytes: Some(1 << 30),
                ..Default::default()
            },
        );
    }

    fn originals(&self) -> Result<Vec<Stored>> {
        self.store.with_store(|s| {
            let mut originals = Vec::new();
            for part in s.parts() {
                originals.extend(s.captures(&part)?.into_iter().filter(|c| c.archived));
            }
            assert_eq!(s.verify()?, originals.len() as u64);
            Ok(originals)
        })
    }

    async fn run(
        &self,
        request: &CrawlRequest,
        log: impl FnMut(&owc_crawl::work::CaptureReport),
    ) -> Result<owc_crawl::Report> {
        let (_tx, rx) = watch::channel(owc_crawl::Signal::Running);
        let result = timeout(
            Duration::from_secs(30),
            crawl_shared(
                &self.fetcher,
                &self.store,
                self.dir.path(),
                request,
                rx,
                &Logs::default(),
                log,
            ),
        )
        .await??;
        let CrawlOutcome::Finished(report) = result else {
            panic!("cancelled")
        };
        Ok(report)
    }
}

fn request(server: &TestServer, host: &str, limit: u64) -> CrawlRequest {
    CrawlRequest {
        pattern: Pattern::parse(&format!("http://{host}:{}/*", server.main)).unwrap(),
        from: None,
        limit,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_one_query_spares_the_other_query_crawl_and_sealed_copy() -> Result<()> {
    use super::sealed::distributed::{collect, start, wait_for_sql};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let holder = Member::new(
        &net,
        &lookup,
        &server,
        true,
        None,
        crate::test_server::fast_pace(),
    )
    .await?;
    let reader = Peer::new(&net, &lookup).await;
    fs::write(
        reader.dir.path().join("contribution.json"),
        r#"{"roles":["storage:archive"]}"#,
    )?;
    let service = holder.service();
    reader
        .service
        .routes([(holder.id(), service.endpoint.addr())].into())?;
    holder
        .run(&request(&server, "size.test", 1), |_| {})
        .await?;
    let mut jobs = std::mem::take(&mut *holder.discovery.indexing.lock().unwrap());
    while let Some(job) = jobs.join_next().await {
        job?;
    }
    let path = holder.store.with_store(|s| s.seal())?.unwrap();
    let segment = Segment::parse(&path).unwrap();
    owc_store::build_missing_rows(
        holder.dir.path(),
        &parse_program::parse_program(Default::default()),
        &AtomicBool::new(false),
    )?;
    service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    let count = "SELECT count(*) FROM captures WHERE site='size.test'";
    let pause = holder.store.readers().pause();
    let cancelled = start(&reader, count).await?;
    let other = start(&reader, count).await?;
    assert_eq!(service.sql.free(), 0);
    let next = request(&server, "feeds.test", 2);
    let captured = Notify::new();
    let mut crawl = std::pin::pin!(holder.run(&next, |_| captured.notify_one()));
    tokio::select! {
        _ = captured.notified() => (),
        result = &mut crawl => panic!("crawl did not overlap: {result:?}"),
    }
    let size = path.metadata()?.len();
    let used = reader.service.used();
    let keep = Session::Keep(
        segment,
        size,
        [(holder.id(), service.statement(segment, true))].into(),
        Servers::new(),
    );
    let (copy, mut receipt) = service.begin(reader.id().into(), &keep).await?;
    timeout(Duration::from_secs(5), async {
        while reader.service.used() != used + size {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    drop(cancelled);
    drop(pause);
    let finish = async {
        service.provide(&copy, segment).await?;
        let reply = serde_json::from_slice(&receipt.read_to_end(protocol::MAX_METADATA).await?)?;
        ensure!(
            matches!(reply, Reply::State(s) if s.stored && service.valid(segment, reader.id(), &s))
        );
        reader.service.local(segment).await?;
        Ok::<_, anyhow::Error>(())
    };
    let (report, (), (rows, _)) = timeout(Duration::from_secs(15), async {
        tokio::try_join!(crawl, finish, collect(other))
    })
    .await??;
    assert_eq!(rows, [vec![owc_query::Value::Integer(1)]]);
    assert_eq!(report.captured, 2);
    assert_eq!(reader.service.used(), disk::stored(reader.dir.path())?);
    assert!(reader.service.write.try_lock().is_ok());
    wait_for_sql(service).await
}

#[tokio::test]
async fn four_fetchers_follow_the_same_feeds_without_waiting_for_sql_or_moving_originals()
-> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let gate = Arc::new(Barrier::new(4));
    let mut members = Vec::new();
    for i in 0..5 {
        members.push(
            Member::new(
                &net,
                &lookup,
                &server,
                i == 0,
                Some(gate.clone()),
                crate::test_server::fast_pace(),
            )
            .await?,
        );
    }
    let first = &members[0];
    for helper in &members[1..] {
        first.set_contribution(helper, &["compute:crawl"]);
    }
    fs::write(
        members[4].dir.path().join("contribution.json"),
        r#"{"roles":["storage:archive"]}"#,
    )?;
    let mut held = Vec::new();
    for m in &members {
        held.push(m.service().live_write.lock().await);
    }
    let mut progress = BTreeSet::new();
    let report = first
        .run(&request(&server, "feeds.test", 100), |v| {
            assert!(progress.insert(v.address.to_string()));
        })
        .await?;
    assert_eq!(report.ending, Ending::Finished);
    assert_eq!(report.captured, 13);
    let index = owc_crawl::index::Index::read(first.dir.path())?.unwrap();
    let summary = index.record(&report.crawl)?.unwrap().0;
    assert_eq!(summary.phase, owc_crawl::index::Phase::Finished);
    assert_eq!(summary.fleet, first.service().fleets.own.binding);
    assert_eq!(
        (summary.capture_limit, summary.archived, summary.indexed),
        (100, 13, 0)
    );
    let mut accepted = index
        .batch(&summary, 0, 13, false)?
        .into_iter()
        .map(|(_, id)| id)
        .collect::<BTreeSet<_>>();
    let mut urls = BTreeSet::new();
    for (i, m) in members.iter().enumerate() {
        let originals = m.originals()?;
        assert_eq!(originals.is_empty(), i == 4);
        assert!(m.service().payloads.lock().unwrap().is_empty());
        if i > 0 {
            assert!(!m.dir.path().join("crawls").exists());
        }
        for stored in originals {
            assert!(accepted.remove(&stored.capture_id));
            assert_eq!(*stored.record.peer, *m.id().as_bytes());
            assert_eq!(
                stored.record.fleet_binding()?,
                m.service().fleets.own.binding
            );
            assert_eq!(
                stored.record.fleet_binding()?.fleet_id == summary.fleet.fleet_id,
                i == 0
            );
            assert_eq!(stored.record.crawl, report.crawl);
            assert!(urls.insert(stored.record.url));
        }
    }
    assert!(accepted.is_empty());
    assert_eq!(urls, progress);
    assert_eq!(server.log().await.len(), 13);
    assert!(urls.iter().any(|url| url.ends_with("/from/rss2/1")));
    drop(held);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn a_large_list_of_links_caps_discovery_without_losing_the_capture() -> Result<()> {
    let server = TestServer::start().await;
    for kind in ["count", "bytes"] {
        for shared in [false, true] {
            let net = Network::new(None).unwrap();
            let lookup = MemoryLookup::new();
            let (first, helper) = if shared {
                let (first, helper) = pair(&server, &net, &lookup).await?;
                (first, Some(helper))
            } else {
                (
                    Member::new(
                        &net,
                        &lookup,
                        &server,
                        true,
                        None,
                        crate::test_server::fast_pace(),
                    )
                    .await?,
                    None,
                )
            };
            let mut request = request(&server, "size.test", 5);
            let list = request.pattern.start().join(&format!("/links/{kind}"))?;
            request.from = Some(if shared {
                list.join(&format!("/links/{kind}/start"))?
            } else {
                list.clone()
            });
            let mut capped = Vec::new();
            let report = first
                .run(&request, |capture| {
                    if capture.truncated {
                        capped.push(capture.address.clone());
                    }
                })
                .await?;
            assert_eq!((report.captured, report.ending), (5, Ending::Capped));
            assert_eq!(capped, std::slice::from_ref(&list));
            let local = first.originals()?;
            let remote = helper
                .as_ref()
                .map(Member::originals)
                .transpose()?
                .unwrap_or_default();
            assert_eq!(local.len() + remote.len(), 5);
            let source = if shared { &remote } else { &local };
            assert!(source.iter().any(|o| o.record.url == list.as_str()));
            if shared {
                let reports = first.service().reports.lock().unwrap();
                assert!(reports.iter().any(|(_, _, n)| *n > 100_000));
                assert!(
                    reports
                        .iter()
                        .all(|(_, n, _)| *n <= owc_crawl::work::MAX_REPORT + 1)
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn a_hundred_peers_discover_fetchers_beyond_the_starters_neighbours() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let first = Member::new(
        &net,
        &MemoryLookup::new(),
        &server,
        true,
        None,
        Pace::default(),
    )
    .await?;
    let mut tasks = tokio::task::JoinSet::new();
    let mut exchange = |member: &Member| {
        let discovery = member.discovery.clone();
        let dir = member.dir.path().to_owned();
        tasks.spawn(async move { discovery.exchange(&dir).await.unwrap() });
    };
    exchange(&first);
    let mut helpers: Vec<Member> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    for i in 0..100 {
        let parent = if i < 4 { &first } else { &helpers[i / 4 - 1] };
        let joined = Network::join(&parent.discovery.invite()).unwrap().network;
        let lookup = MemoryLookup::from_endpoint_info([parent.service().endpoint.addr()]);
        let member = Member::new(&joined, &lookup, &server, false, None, Pace::default()).await?;
        exchange(&member);
        tokio::time::timeout_at(deadline, async {
            while member
                .service()
                .neighbours
                .lock()
                .unwrap()
                .contributions()
                .is_empty()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("only {i} peers joined"))?;
        helpers.push(member);
    }
    println!(
        "100 joined; {} direct, {} contributions across others",
        first
            .service()
            .neighbours
            .lock()
            .unwrap()
            .contributions()
            .len(),
        helpers
            .iter()
            .map(|m| m.service().neighbours.lock().unwrap().contributions().len())
            .sum::<usize>()
    );
    let seed = first.run(&request(&server, "big.test", 1), |_| {}).await?;
    assert_eq!(seed.captured, 1);
    let service = first.service();
    assert!(service.reports.lock().unwrap().is_empty());
    assert!(service.load.lock().unwrap().invitations.is_empty());
    assert!(service.lookups.lock().unwrap().is_empty());
    let small = first.run(&request(&server, "big.test", 3), |_| {}).await?;
    assert_eq!(small.captured, 3);
    assert!(service.lookups.lock().unwrap().is_empty());
    assert_eq!(service.reports.lock().unwrap().drain(..).count(), 1);
    assert_eq!(
        service.load.lock().unwrap().invitations.drain(..).count(),
        1
    );
    let mut peak = 0;
    let mut disk = 0;
    let mut db = None;
    let report = first
        .run(&request(&server, "big.test", 100), |v| {
            let path = first.dir.path().join("crawls").join(&v.crawl);
            let db = db.get_or_insert_with(|| {
                rusqlite::Connection::open(path.with_extension("sqlite")).unwrap()
            });
            peak = peak.max(
                db.query_row(
                    "SELECT count(*) FROM pages WHERE done=0 AND expires IS NOT NULL",
                    [],
                    |row| row.get::<_, usize>(0),
                )
                .unwrap(),
            );
            disk = disk.max(
                ["sqlite", "sqlite-wal", "sqlite-shm"]
                    .iter()
                    .map(|ext| path.with_extension(ext).metadata().map_or(0, |m| m.len()))
                    .sum::<u64>(),
            );
        })
        .await?;
    assert_eq!(report.captured, 100);
    let neighbours = service.neighbours.lock().unwrap().contributions();
    assert!(neighbours.len() <= 5);
    let contacted = service.lookups.lock().unwrap().clone();
    let contacts = contacted.len();
    let discovery = contacted.iter().map(|(_, n)| n).sum::<usize>();
    let invited = service.load.lock().unwrap().invitations.clone();
    let invitations = invited.len();
    let reserved = service.load.lock().unwrap().peak
        * (3 * owc_crawl::work::MAX_REPORT + owc_crawl::work::MAX_LINKS);
    println!(
        "100 Gossip peers: seed alone, no lookups or invitations; 3 captures, one invitation and no lookups; 100 captures, {} direct neighbours, {contacts} recommendation contacts ({discovery} application bytes), {invitations} invitations, peak {peak} simultaneous remote assignments, peak starter report budget {reserved} bytes",
        neighbours.len()
    );
    assert!(contacts > 0 && contacts < 100);
    assert_eq!(
        contacts,
        contacted
            .iter()
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>()
            .len()
    );
    assert!(peak > 16);
    assert!(reserved <= 2 << 30);
    let mut active = 0;
    let mut gap = i64::MAX;
    let mut urls = BTreeSet::new();
    let mut archived = 0;
    let mut remote = 0;
    for m in helpers.iter().chain([&first]) {
        let mut times = Vec::new();
        for stored in m.originals()? {
            if stored.record.crawl == report.crawl {
                assert_eq!(*stored.record.peer, *m.id().as_bytes());
                assert_eq!(
                    stored.record.fleet_binding()?,
                    m.service().fleets.own.binding
                );
                assert!(urls.insert(stored.record.url));
                archived += stored.record.byte_length.unwrap();
                remote += usize::from(m.id() != first.id());
                times.push(stored.record.observed_at);
            }
        }
        active += usize::from(!times.is_empty());
        for pair in times.windows(2) {
            gap = gap.min(pair[1] - pair[0]);
        }
    }
    assert_eq!(urls.len(), 100);
    assert!(active > 17);
    assert!((1_000_000_000..i64::MAX).contains(&gap));
    let reports = first.service().reports.lock().unwrap();
    let bytes = reports.iter().map(|r| r.1).sum::<usize>();
    let links = reports.iter().map(|r| r.2).sum::<usize>();
    assert_eq!(reports.len(), remote);
    assert!((1..8 << 20).contains(&disk));
    assert!(links > 0 && bytes < archived as usize);
    println!(
        "{active} fetchers, shortest gap {gap} ns, peak starter queue {disk} bytes, {} remote reports {bytes} bytes including {links} gzip candidates, {archived} document bytes (excluding separate archive and SQL traffic)",
        reports.len()
    );
    Ok(())
}

async fn pair(
    server: &TestServer,
    net: &Network,
    lookup: &MemoryLookup,
) -> Result<(Member, Member)> {
    let gate = Arc::new(Barrier::new(2));
    let member = async |starter| {
        Member::new(
            net,
            lookup,
            server,
            starter,
            Some(gate.clone()),
            crate::test_server::fast_pace(),
        )
        .await
    };
    let first = member(true).await?;
    let helper = member(false).await?;
    first.set_contribution(&helper, &["compute:crawl"]);
    Ok((first, helper))
}

#[tokio::test]
async fn an_interrupted_crawl_keeps_the_helpers_links_not_its_original() -> Result<()> {
    let server = TestServer::start().await;
    let (first, helper) = pair(&server, &Network::new(None).unwrap(), &MemoryLookup::new()).await?;
    let request = request(&server, "feeds.test", 100);
    let (stop, rx) = watch::channel(owc_crawl::Signal::Running);
    let mut reported = Vec::new();
    let outcome = timeout(
        Duration::from_secs(15),
        crawl_shared(
            &first.fetcher,
            &first.store,
            first.dir.path(),
            &request,
            rx,
            &Logs::default(),
            |v| {
                if matches!(v.archive,owc_crawl::work::Archive::Confirmed(id) if id==helper.id()) {
                    stop.send(owc_crawl::Signal::Shutdown).unwrap();
                }
                reported.push(v.address.clone());
            },
        ),
    )
    .await??;
    assert_eq!(outcome, CrawlOutcome::Cancelled);
    let originals = helper.originals()?;
    assert_eq!(originals.len(), 1);
    assert!(originals[0].record.url.ends_with("/atom.xml"));
    let crawl = originals[0].record.crawl.clone();
    assert!(
        first
            .originals()?
            .iter()
            .all(|c| c.capture_id != originals[0].capture_id)
    );
    helper.discovery.shutdown().await;
    first.discovery.shutdown().await;
    drop(helper);
    let Member {
        dir,
        store,
        discovery,
        ..
    } = first;
    drop(store);
    drop(discovery);
    let mut store = Store::open(dir.path())?;
    let resumed = owc_crawl::crawl(
        &server.fetcher(),
        &mut store,
        dir.path(),
        &request,
        &parse_program::parse_program(Default::default()),
        |v| {
            assert!(!reported.contains(&v.address));
            reported.push(v.address.clone());
        },
    )
    .await?;
    assert!(resumed.carried_on);
    assert_eq!(resumed.crawl, crawl);
    assert_eq!(resumed.captured, 13);
    assert!(reported.iter().any(|url| url.path() == "/from/atom/1"));
    assert_eq!(reported.len(), 13);
    Ok(())
}

#[tokio::test]
async fn a_helper_reports_refusal_or_delegates_a_check_of_the_lost_receipt_only() -> Result<()> {
    for lose in [false, true] {
        let server = TestServer::start().await;
        let net = Network::new(None).unwrap();
        let lookup = MemoryLookup::new();
        let (first, helper) = pair(&server, &net, &lookup).await?;
        let archive = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
        fs::write(
            helper.dir.path().join("contribution.json"),
            r#"{"roles":["compute:crawl"]}"#,
        )?;
        helper
            .service()
            .ask(archive.id().into(), Request::Routes)
            .await?;
        helper.set_contribution(&archive, &[ARCHIVE]);
        if lose {
            archive
                .service()
                .lose_acceptance
                .store(true, Ordering::Relaxed);
        } else {
            fs::write(
                archive.dir.path().join("contribution.json"),
                r#"{"roles":[]}"#,
            )?;
        }
        let request = request(&server, "feeds.test", 3);
        let failure = first.run(&request, |_| {}).await.unwrap_err().to_string();
        assert!(
            failure.contains(if lose {
                "archive unconfirmed"
            } else {
                "archive failed"
            }),
            "{failure}"
        );
        if !lose {
            assert!(failure.contains("refused this capture"), "{failure}");
            assert!(helper.service().payloads.lock().unwrap().is_empty());
        }
        let id = helper.id();
        helper.discovery.shutdown().await;
        drop(helper);
        let saved = archive
            .originals()?
            .into_iter()
            .find(|c| *c.record.peer == *id.as_bytes());
        assert_eq!(saved.is_some(), lose);
        if !lose {
            let first_capture = first.originals()?.remove(0);
            *first.service().neighbours.lock().unwrap() = Default::default();
            let resumed = first
                .run(&request, |v| assert_ne!(v.address.path(), "/"))
                .await?;
            assert!(resumed.carried_on);
            assert_eq!(resumed.crawl, first_capture.record.crawl);
            assert_eq!(resumed.captured, 3);
            assert_eq!(first.originals()?.len(), 3);
        }
        if let Some(saved) = saved {
            assert!(failure.contains(&owc_store::hex(&saved.capture_id)));
            let accepted = |dir: &std::path::Path| -> Result<Vec<[u8; 32]>> {
                let index = owc_crawl::index::Index::read(dir)?.unwrap();
                let s = index.record(&saved.record.crawl)?.unwrap().0;
                let ids = index.batch(&s, 0, 3, false)?;
                assert_eq!(s.archived, ids.len() as u64);
                Ok(ids.into_iter().map(|(_, id)| id).collect())
            };
            assert!(!accepted(first.dir.path())?.contains(&saved.capture_id));
            let path = first
                .dir
                .path()
                .join("crawls")
                .join(format!("{}.sqlite", saved.record.crawl));
            let bytes: Vec<u8> = rusqlite::Connection::open(path)?.query_row(
                "SELECT checking FROM pages WHERE owner=? AND checking IS NOT NULL",
                [id.to_string()],
                |r| r.get(0),
            )?;
            let permission = owc_crawl::work::ResultPage::decode(&bytes)?
                .capture
                .permission
                .unwrap();
            for (receiver, starter, capture) in [
                (&first, first.id(), saved.capture_id),
                (&archive, id, saved.capture_id),
                (&archive, first.id(), [0; 32]),
            ] {
                assert!(
                    receiver
                        .service()
                        .check_for(starter, "feeds.test".into(), capture, id, permission)
                        .await
                        .is_err()
                );
            }
            first.discovery.shutdown().await;
            let Member {
                dir,
                fetcher,
                store,
                discovery,
            } = first;
            drop(store);
            drop(discovery);
            let restarted =
                Member::open(&net, Endpoint::builder(presets::Minimal), dir, fetcher).await?;
            let report = restarted
                .run(&request, |v| {
                    assert_ne!(v.address.as_str(), saved.record.url)
                })
                .await?;
            assert_eq!(report.crawl, saved.record.crawl);
            assert_eq!(report.captured, 3);
            let ids = accepted(restarted.dir.path())?;
            assert_eq!(ids.len(), 3);
            assert_eq!(ids.iter().filter(|id| **id == saved.capture_id).count(), 1);
            assert_eq!(
                server
                    .log()
                    .await
                    .iter()
                    .filter(|r| r["target"] == "/atom.xml")
                    .count(),
                1
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_missing_pre_queue_write_fails_once_instead_of_blocking_the_command() -> Result<()> {
    use owc_crawl::file::{CrawlFile, State};
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let archive = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    for staged in [false, true] {
        let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
        let request = request(&server, "feeds.test", 1);
        let id = if staged {
            let mut record =
                owc_store::CaptureRecord::new(request.pattern.start().as_str(), 1, "1p1");
            record.http_status = Some(200);
            first
                .store
                .with_store(|s| {
                    let signed = s.prepare(record, None, None)?;
                    s.keep_rows(
                        &owc_store::Part {
                            site: String::new(),
                            prefix: "crawl-1p1".into(),
                        },
                        &signed,
                    )
                })?
                .capture_id
        } else {
            [0; 32]
        };
        CrawlFile {
            id: "1p1".into(),
            pattern: request.pattern.to_string(),
            from: None,
            limit: 1,
            state: State::Unconfirmed {
                peer: iroh_tickets::endpoint::EndpointTicket::new(
                    archive.service().endpoint.addr(),
                ),
                id,
            },
        }
        .write(first.dir.path())?;
        let failure = first
            .run(&request, |_| panic!("refetched"))
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("archive failed"), "{failure}");
        assert_eq!(CrawlFile::all(first.dir.path())?[0].state, State::Failed);
        let next = first.run(&request, |_| {}).await?;
        assert!(!next.carried_on);
        assert_eq!(next.captured, 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_later_crawl_can_take_a_spare_session_after_its_current_report() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (first, _helper) = pair(&server, &net, &lookup).await?;
    let other = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    first.set_contribution(&other, &["compute:crawl"]);
    let team = |site| {
        first
            .discovery
            .replication
            .fetchers(site, tokio::sync::mpsc::channel(1).0)
    };
    let mut early = team("big.test");
    let mut later = team("feeds.test");
    let mut jobs = early.recruit(2, &mut |_| true);
    assert_eq!(jobs.len(), 2);
    assert!(later.recruit(2, &mut |_| true).is_empty());
    assert!(early.can_assign(None));
    let cost = Some(Duration::from_millis(5));
    assert!(!early.can_assign(cost));
    drop(jobs.pop());
    assert!(early.recruit(1, &mut |_| true).is_empty());
    assert!(early.can_assign(cost));
    let shared = later.recruit(2, &mut |_| true);
    assert_eq!(shared.len(), 1);
    assert_ne!(jobs[0].0, shared[0].0);
    Ok(())
}

#[tokio::test]
async fn two_crawls_share_one_budget_drain_reports_and_resume() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
    let mut helpers = Vec::new();
    for _ in 0..4 {
        let helper = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
        first.set_contribution(&helper, &["compute:crawl"]);
        helpers.push(helper);
    }
    let mut held = Vec::new();
    for h in &helpers {
        held.push(h.service().reply_gate.lock().await);
    }
    let limits = first.dir.path().join("contribution.json");
    fs::write(&limits, r#"{"memory_bytes":23068672,"cpu_millicores":200}"#)?;
    let service = first.service();
    let pressure = async {
        let mut replies: FuturesUnordered<_> = helpers
            .iter()
            .enumerate()
            .map(|(index, h)| async move {
                h.service().reached_gate.notified().await;
                index
            })
            .collect();
        let first = replies.next().await.unwrap();
        replies.next().await.unwrap();
        assert_eq!(service.load.lock().unwrap().invitations.len(), 2);
        service.load.lock().unwrap().next_decode = Some(Duration::from_millis(500));
        drop(held.remove(first));
        while service.load.lock().unwrap().active.len() == 2 {
            tokio::task::yield_now().await;
        }
        assert_eq!(service.reports.lock().unwrap().len(), 1);
        assert!(service.load.lock().unwrap().processing.unwrap() >= Duration::from_millis(500));
        assert_eq!(service.load.lock().unwrap().invitations.len(), 2);
        fs::write(&limits, r#"{"cpu_millicores":0}"#)?;
        tokio::time::pause();
        tokio::time::advance(Duration::from_millis(250)).await;
        tokio::time::resume();
        drop(held);
        while !service.load.lock().unwrap().active.is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(service.reports.lock().unwrap().len(), 2);
        assert_eq!(service.load.lock().unwrap().invitations.len(), 2);
        fs::remove_file(&limits)?;
        Ok::<_, anyhow::Error>(())
    };
    let run = async |host| {
        let mut seen = BTreeSet::new();
        let report = first
            .run(&request(&server, host, 10), |v| {
                assert!(seen.insert(v.address.clone()));
            })
            .await?;
        assert_eq!((report.captured, seen.len()), (10, 10));
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(20), async {
        tokio::try_join!(run("big.test"), run("feeds.test"), pressure)
    })
    .await??;
    assert!(service.reports.lock().unwrap().len() > 2);
    assert_eq!(server.log().await.len(), 20);
    Ok(())
}

#[tokio::test]
async fn a_recommendation_supplies_the_address_survives_a_second_crawl_and_is_not_a_neighbour()
-> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
    let hub = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    let bob = Member::new(
        &net,
        &MemoryLookup::new(),
        &server,
        false,
        None,
        Pace::default(),
    )
    .await?;
    first.set_contribution(&hub, &[]);
    hub.set_contribution(&bob, &["compute:crawl"]);
    let _contact = hub
        .service()
        .endpoint
        .connect(bob.service().endpoint.addr(), ALPN)
        .await?;
    let service = first.service();
    fs::write(
        first.dir.path().join("contribution.json"),
        r#"{"memory_bytes":11534336}"#,
    )?;
    for (host, limit) in [("feeds.test", 3), ("big.test", 7)] {
        let mut expired = false;
        let report = first
            .run(&request(&server, host, limit), |_| {
                if !expired && service.reports.lock().unwrap().len() >= 2 {
                    let mut peers = service.neighbours.lock().unwrap();
                    peers.recommended.get_mut(&bob.id()).unwrap().expires =
                        tokio::time::Instant::now();
                    assert!(peers.candidates("compute:crawl").next().is_none());
                    expired = true;
                }
            })
            .await?;
        assert_eq!(report.captured, limit);
        if limit > 3 {
            assert!(expired);
            assert!(service.reports.lock().unwrap().len() >= 3);
        }
        assert_eq!(service.lookups.lock().unwrap().len(), 1);
        assert_eq!(service.lookups.lock().unwrap()[0].0, hub.id());
        assert!(!service.neighbours.lock().unwrap().direct(&bob.id()));
        let captures = bob.originals()?;
        let capture = captures
            .iter()
            .find(|s| s.record.crawl == report.crawl)
            .unwrap();
        assert_eq!(*capture.record.peer, *bob.id().as_bytes());
        let url = url::Url::parse(&capture.record.url)?;
        assert!(server.log().await.iter().any(|r| r["target"] == url.path()));
    }
    assert_eq!(
        service.load.lock().unwrap().invitations,
        [bob.id(), bob.id()]
    );
    assert!(hub.originals()?.is_empty());
    assert_eq!(server.log().await.len(), 10);
    Ok(())
}

#[tokio::test]
async fn a_direct_contribution_avoids_search_until_refusal_and_a_vanished_alternative_does_not_stop_local_work()
-> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
    let hub = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    let direct = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    let other = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    let service = first.service();
    let run = async |host| {
        let report = first.run(&request(&server, host, 3), |_| {}).await?;
        assert_eq!(report.captured, 3);
        Ok::<_, anyhow::Error>(())
    };
    first.set_contribution(&direct, &["compute:crawl"]);
    first.set_contribution(&hub, &[]);
    hub.set_contribution(&other, &["compute:crawl"]);
    run("feeds.test").await?;
    assert_eq!(direct.originals()?.len(), 1);
    assert!(service.lookups.lock().unwrap().is_empty());
    fs::write(
        direct.dir.path().join("contribution.json"),
        r#"{"roles":[]}"#,
    )?;
    run("big.test").await?;
    assert_eq!(other.originals()?.len(), 1);
    assert_eq!(
        service.load.lock().unwrap().invitations,
        [direct.id(), direct.id(), other.id()]
    );
    other.discovery.shutdown().await;
    first.set_contribution(&direct, &[]);
    run("feeds.test").await?;
    assert_eq!(first.originals()?.len(), 7);
    assert_eq!(server.log().await.len(), 9);
    assert!(service.load.lock().unwrap().invitations[3..].contains(&other.id()));
    Ok(())
}

#[tokio::test]
async fn busy_dials_and_a_lull_do_not_use_up_the_only_route_to_a_helper() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
    let hub = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    let bob = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    first.set_contribution(&hub, &[]);
    hub.set_contribution(&bob, &["compute:crawl"]);
    let service = &first.discovery.replication;
    let busy = service
        .dials
        .try_acquire_many(service.dials.available_permits() as u32)?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let mut team = service.fetchers("feeds.test", tx);
    tokio::time::pause();
    assert!(team.recruit(1, &mut |_| true).is_empty());
    assert!(futures::poll!(team.discovery()).is_pending());
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::time::resume();
    drop(busy);
    let held = hub.service().reply_gate.lock().await;
    assert!(team.recruit(1, &mut |_| true).is_empty());
    timeout(Duration::from_secs(2), async {
        tokio::select! {
            _ = team.discovery() => panic!("lookup ended before the hub replied"),
            _ = hub.service().reached_gate.notified() => (),
        }
    })
    .await?;
    assert!(team.recruit(0, &mut |_| true).is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(1200)).await;
    tokio::time::resume();
    assert!(futures::poll!(team.discovery()).is_pending());
    assert!(team.recruit(1, &mut |_| true).is_empty());
    drop(held);
    timeout(Duration::from_secs(2), team.discovery()).await?;
    assert_eq!(team.recruit(1, &mut |_| true)[0].0, bob.id());
    assert_eq!(service.lookups.lock().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_unusable_shortlist_cannot_hide_a_candidate_or_grant_it_membership() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(&net, &lookup, &server, true, None, Pace::default()).await?;
    let hub = Member::new(&net, &lookup, &server, false, None, Pace::default()).await?;
    first.set_contribution(&hub, &[]);
    let mut keys: Vec<_> = (0..9).map(|_| SecretKey::generate()).collect();
    keys.sort_by_key(SecretKey::public);
    let outsider = Peer::open(
        &Network::new(None).unwrap(),
        &lookup,
        tempfile::tempdir()?,
        keys.pop().unwrap(),
    )
    .await;
    let (_, mut contribution) = outsider.contribution(&["compute:crawl"]);
    contribution.cpu_millicores = Some(1000);
    {
        let mut peers = hub.service().neighbours.lock().unwrap();
        for key in keys {
            peers.set_contribution(key.public(), contribution.clone());
        }
        contribution.memory_bytes = Some(2 << 30);
        peers.set_contribution(outsider.id(), contribution);
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut team = first.discovery.replication.fetchers("feeds.test", tx);
    assert!(team.recruit(1, &mut |_| true).is_empty());
    timeout(Duration::from_secs(2), team.discovery()).await?;
    let (peer, invite) = team.recruit(1, &mut |_| true).pop().unwrap();
    assert_eq!(peer, outsider.id());
    assert!(invite.await.is_err());
    assert!(rx.try_recv().is_err());
    assert!(server.log().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn overlapping_cycles_stop_and_only_the_requester_makes_invitations() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let outsider = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let role = "compute:sql";
    for (host, peer) in [
        (&first, &a),
        (&first, &b),
        (&a, &c),
        (&b, &c),
        (&c, &a),
        (&c, &first),
    ] {
        let (id, contribution) = peer.contribution(&[role]);
        host.service
            .neighbours
            .lock()
            .unwrap()
            .set_contribution(id, contribution);
    }
    assert!(
        outsider
            .service
            .ask(a.id().into(), Request::RecommendV1(role.into()))
            .await
            .is_err()
    );
    assert!(outsider.service.unreachable.lock().unwrap().is_empty());
    let mut search = recommend::Search::default();
    while search.step(&first.service, role, true).await {}
    assert_eq!(first.service.lookups.lock().unwrap().len(), 3);
    assert_eq!(
        first
            .service
            .neighbours
            .lock()
            .unwrap()
            .candidates(role)
            .map(|c| c.addr.id)
            .collect::<BTreeSet<_>>(),
        [a.id(), b.id(), c.id()].into()
    );
    for peer in [&a, &b, &c] {
        assert!(peer.service.lookups.lock().unwrap().is_empty());
        assert!(peer.service.load.lock().unwrap().invitations.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn an_invitation_needs_membership_and_spare_resources_on_both_sides() -> Result<()> {
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (first, helper) = pair(&server, &net, &lookup).await?;
    let outsider = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let invite = || Session::CrawlV1("feeds.test".into());
    assert!(
        outsider
            .service
            .begin(helper.id().into(), &invite())
            .await
            .is_err()
    );
    let declined = async || {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let mut team = first.discovery.replication.fetchers("feeds.test", tx);
        let (id, invite) = team.recruit(1, &mut |_| true).pop().unwrap();
        assert_eq!(id, helper.id());
        tokio::select! {
            biased;
            result = invite => assert!(result.is_err()),
            _ = rx.recv() => panic!("accepted work without spare resources"),
        }
    };
    for settings in [
        r#"{"roles":["compute:crawl"]}"#,
        r#"{"disk_bytes":0}"#,
        r#"{"cpu_millicores":0}"#,
        r#"{"memory_bytes":1024}"#,
        r#"{"roles":[]}"#,
    ] {
        fs::write(helper.dir.path().join("contribution.json"), settings)?;
        declined().await;
    }
    fs::remove_file(helper.dir.path().join("contribution.json"))?;
    fs::write(
        first.dir.path().join("contribution.json"),
        r#"{"memory_bytes":1024}"#,
    )?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(250)).await;
    tokio::time::resume();
    let (tx, _) = tokio::sync::mpsc::channel(1);
    let mut team = first.discovery.replication.fetchers("feeds.test", tx);
    assert!(team.recruit(1, &mut |_| true).is_empty());
    assert!(server.log().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_declined_invitation_wakes_again_even_if_no_fetch_has_finished() -> Result<()> {
    let server = TestServer::start().await;
    let (first, helper) = pair(&server, &Network::new(None).unwrap(), &MemoryLookup::new()).await?;
    let busy = helper.service().fetching.lock().await;
    let request = request(&server, "feeds.test", 3);
    let crawl = first.run(&request, |_| {});
    let available = async {
        helper.service().reached_gate.notified().await;
        drop(busy);
    };
    let (report, _) = timeout(Duration::from_secs(6), async {
        tokio::join!(crawl, available)
    })
    .await?;
    assert_eq!(report?.captured, 3);
    assert_eq!(helper.originals()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn losing_the_connection_with_one_capture_due_does_not_finish_or_stall_the_crawl()
-> Result<()> {
    missing_report(None).await
}

#[tokio::test]
async fn broken_and_oversized_reports_are_not_treated_as_empty_link_lists() -> Result<()> {
    missing_report(Some(|bytes| {
        let first = bytes.iter().position(|b| *b == b'\n').unwrap() + 1;
        bytes.truncate(first);
        bytes.extend_from_slice(b"broken gzip");
    }))
    .await?;
    missing_report(Some(|bytes| {
        bytes.resize(owc_crawl::work::MAX_REPORT + 1, 0)
    }))
    .await
}

async fn missing_report(edit: Option<fn(&mut Vec<u8>)>) -> Result<()> {
    let server = TestServer::start().await;
    let (first, helper) = pair(&server, &Network::new(None).unwrap(), &MemoryLookup::new()).await?;
    if let Some(edit) = edit {
        helper.service().edit_report.set(edit).unwrap();
    }
    let hold = helper.service().reply_gate.lock().await;
    let request = request(&server, "big.test", 100);
    let (_tx, rx) = watch::channel(owc_crawl::Signal::Running);
    let logs = Logs::open(first.dir.path());
    let ready = tokio::sync::Notify::new();
    let mut seen = BTreeSet::new();
    let mut crawl = Box::pin(crawl_shared(
        &first.fetcher,
        &first.store,
        first.dir.path(),
        &request,
        rx,
        &logs,
        |v| {
            assert!(seen.insert(v.address.clone()));
            if seen.len() == 99 {
                ready.notify_one()
            }
        },
    ));
    tokio::select! {
        result = &mut crawl => panic!("premature finish: {result:?}"),
        result = timeout(Duration::from_secs(30), async {
            helper.service().reached_gate.notified().await;
            ready.notified().await;
        }) => result?,
    }
    let original = helper.originals()?.pop().unwrap();
    let path = first
        .dir
        .path()
        .join("crawls")
        .join(format!("{}.sqlite", original.record.crawl));
    let db = rusqlite::Connection::open(path)?;
    let expiry: u64 = db.query_row(
        "SELECT expires FROM pages WHERE done=0 AND owner=?",
        [helper.id().to_string()],
        |r| r.get(0),
    )?;
    if edit.is_none() {
        helper.service().endpoint.close().await;
    }
    drop(hold);
    tokio::select! {
        result = &mut crawl => panic!("interrupted report ended the crawl: {result:?}"),
        result = timeout(Duration::from_secs(10), async {
            while !written(first.dir.path()).contains("crawl_interrupted") {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    tokio::time::pause();
    let due = std::time::UNIX_EPOCH + Duration::from_nanos(expiry);
    let left = due.duration_since(std::time::SystemTime::now())?;
    tokio::time::advance(left - Duration::from_secs(1)).await;
    tokio::select! {
        biased;
        result = &mut crawl => panic!("premature finish: {result:?}"),
        _ = tokio::task::yield_now() => (),
    }
    let waiting: (u64, u64) = db.query_row(
        "SELECT count(*) FILTER (WHERE done), sum(attempt) FROM pages",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(waiting, (99, 100));
    drop(db);
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    let CrawlOutcome::Finished(report) = timeout(Duration::from_secs(10), crawl).await?? else {
        panic!("cancelled")
    };
    assert_eq!(report.captured, 100);
    assert_eq!(seen.len(), 100);
    logs.close();
    assert!(written(first.dir.path()).contains("crawl_retry"));
    let originals = first.originals()?;
    assert_eq!(originals.len(), 100);
    let retried = originals
        .iter()
        .find(|c| c.record.url == original.record.url)
        .unwrap();
    assert_ne!(retried.capture_id, original.capture_id);
    assert_eq!(server.log().await.len(), 101);
    Ok(())
}

async fn sql(dir: &std::path::Path, sql: &str) -> Result<(bool, Vec<Vec<owc_query::Value>>)> {
    let mut answer = owc_query::ask(
        dir,
        sql,
        owc_query::QueryLimits::of_this_machine().unwrap(),
        &Readers::new(),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.map_err(anyhow::Error::msg)?);
    }
    Ok((answer.rows_pending, rows))
}

const PROGRESS: &str = "SELECT crawl, peer, pattern, capture_limit, status, archived, indexed, started_at, updated_at, finished_at FROM crawls ORDER BY started_at DESC LIMIT 10";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn three_missed_live_deliveries_finish_from_the_archive_without_the_site() -> Result<()> {
    use owc_crawl::index::{DATABASE, Index};
    use owc_query::Value::{Integer, Null, Text};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let first = Member::new(
        &net,
        &lookup,
        &server,
        true,
        None,
        crate::test_server::fast_pace(),
    )
    .await?;
    let other = Peer::new(&net, &lookup).await;
    let mut request = request(&server, "size.test", 1000);
    request.pattern = Pattern::parse(&format!("http://size.test:{}/progress/*", server.main))?;
    let a = first.service();
    let contributions = [other.contribution(&[INDEX])].into();
    let mut withheld = Some(
        a.live_bytes
            .try_acquire_many(a.live_bytes.available_permits() as u32)?,
    );
    let mut expected = Vec::new();
    let (_tx, rx) = watch::channel(owc_crawl::Signal::Running);
    let result = timeout(
        Duration::from_secs(180),
        crawl_shared(
            &first.fetcher,
            &first.store,
            first.dir.path(),
            &request,
            rx,
            &Logs::default(),
            |capture| {
                expected.push(capture.id.unwrap());
                if expected.len() == 3 {
                    drop(withheld.take());
                }
                if expected.len() % 16 == 0 {
                    let mut jobs = std::mem::take(&mut *first.discovery.indexing.lock().unwrap());
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async {
                            while let Some(job) = jobs.join_next().await {
                                job.unwrap();
                            }
                        })
                    });
                }
            },
        ),
    )
    .await??;
    let CrawlOutcome::Finished(report) = result else {
        panic!("cancelled")
    };
    assert_eq!((report.captured, report.ending), (1000, Ending::Capped));
    assert_eq!(server.log().await.len(), 1000);
    drop(server);
    let mut jobs = std::mem::take(&mut *first.discovery.indexing.lock().unwrap());
    while let Some(job) = jobs.join_next().await {
        job?;
    }
    let part = owc_store::Part::whole_site("size.test");
    assert_eq!(first.store.with_store(|s| s.records(&part))?.len(), 997);
    let path = first.store.with_store(|s| s.seal())?.unwrap();
    let segment = Segment::parse(&path).unwrap();
    let program = parse_program::parse_program(Default::default());
    let build =
        || owc_store::build_missing_rows(first.dir.path(), &program, &AtomicBool::new(false));
    build()?;
    a.maintain_records(&contributions, 0, true).await?;
    let (pending, rows) = sql(other.dir.path(), PROGRESS).await?;
    assert!(!pending);
    let reader = Peer::new(&net, &lookup).await;
    fs::write(
        reader.dir.path().join("contribution.json"),
        r#"{"roles":[]}"#,
    )?;
    reader
        .service
        .routes([(first.id(), a.endpoint.addr())].into())?;
    let mut answer = reader
        .service
        .sql(
            PROGRESS,
            &Readers::new(),
            owc_query::QueryLimits::of_this_machine().unwrap(),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(answer.status, owc_control::QueryStatus::Summaries(false));
    assert_eq!(answer.next_rows().await.unwrap().unwrap(), rows);
    assert!(answer.next_rows().await.unwrap().is_none());
    answer.finish(&Ok(()));
    let (summary_peers, summary_bytes) = planning::traffic(&reader);
    assert_eq!(summary_peers.len(), 1);
    assert!(summary_bytes < 4096);
    let site = owc_control::parsed::Selection::Site("size.test".into());
    a.publish_parsed(&mut parsed::Publications::default())
        .await?;
    let before = reader.service.parsed(site.clone(), false).await?;
    let zero = "SELECT count(*) FROM captures WHERE site='size.test' AND http_status=404";
    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    let mut gap = reader
        .service
        .sql(zero, &Readers::new(), limits)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        gap.status,
        owc_control::QueryStatus::Shared(owc_control::CaptureCoverage {
            ready: 997,
            archived: 1000,
            ready_outside: 0,
            pending_outside: 0,
        })
    );
    assert_eq!(gap.next_rows().await.unwrap().unwrap(), [vec![Integer(0)]]);
    assert!(gap.next_rows().await.unwrap().is_none());
    gap.finish(&Ok(()));
    assert!(before.incomplete && !before.views.is_empty(), "{before:?}");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][..7],
        [
            Text(report.crawl.clone()),
            Text(first.id().to_string()),
            Text(request.pattern.to_string()),
            Integer(1000),
            Text("indexing".into()),
            Integer(1000),
            Integer(997)
        ]
    );
    assert_eq!(rows[0][9], Null);
    assert!(
        sql(first.dir.path(), "SELECT count(*) FROM dom WHERE name='h9'")
            .await?
            .0
    );
    let mut delivered = 0;
    for _ in 0..1000usize.div_ceil(parsed::BATCH) {
        delivered += a.check_segment(segment, &Logs::default()).await?.accepted;
    }
    assert_eq!(delivered, 3);
    a.maintain_records(&contributions, 1, true).await?;
    assert_eq!(sql(other.dir.path(), PROGRESS).await?.1, rows);
    build()?;
    a.maintain_records(&contributions, 2, true).await?;
    a.publish_parsed(&mut parsed::Publications::default())
        .await?;
    planning::traffic(&reader);
    let plan = reader.service.parsed(site, false).await?;
    assert!(!plan.incomplete, "{plan:?}");
    let (coverage_peers, coverage_bytes) = planning::traffic(&reader);
    assert_eq!(coverage_peers.len(), 1);
    assert!(coverage_bytes < 32000, "{coverage_bytes} bytes");
    let mut complete = reader
        .service
        .sql(zero, &Readers::new(), limits)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        complete.next_rows().await.unwrap().unwrap(),
        [vec![Integer(0)]]
    );
    assert!(complete.next_rows().await.unwrap().is_none());
    complete.finish(&Ok(()));
    assert!(Index::read(reader.dir.path())?.is_none());
    println!(
        "summary: {} peer, {summary_bytes} bytes; site coverage: {} peer, {coverage_bytes} bytes",
        summary_peers.len(),
        coverage_peers.len()
    );
    let (pending, errors) =
        sql(first.dir.path(), "SELECT count(parse_error) FROM documents").await?;
    assert!(!pending);
    assert_eq!(errors, [vec![Integer(1)]]);
    assert_eq!(
        sql(first.dir.path(), "SELECT count(*) FROM dom WHERE name='h1'")
            .await?
            .1,
        [vec![Integer(1)]]
    );
    first.discovery.shutdown().await;
    let other = other.restart(&net, &lookup).await;
    let mut survived = other
        .service
        .sql(PROGRESS, &Readers::new(), limits)
        .await
        .map_err(anyhow::Error::msg)?;
    let after = survived.next_rows().await.unwrap().unwrap();
    assert!(survived.next_rows().await.unwrap().is_none());
    survived.finish(&Ok(()));
    assert_eq!(
        after[0][4..7],
        [Text("completed".into()), Integer(1000), Integer(1000)]
    );
    assert_eq!(after[0][7], rows[0][7]);
    assert_ne!(after[0][9], Null);
    assert_eq!(sql(other.dir.path(), PROGRESS).await?.1, after);
    assert!(
        sql(other.dir.path(), "SELECT count(*) FROM captures")
            .await?
            .0
    );
    let index = Index::read(other.dir.path())?.unwrap();
    let s = index.summaries()?.pop().unwrap();
    index.verify(&s)?;
    assert_eq!(
        index
            .batch(&s, 0, 1000, false)?
            .into_iter()
            .map(|(_, id)| id)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(!other.dir.path().join("crawls").exists());
    assert!(
        fs::read_dir(first.dir.path().join("crawls"))?
            .next()
            .is_none()
    );
    println!(
        "{rows:?} -> {after:?}; 3 repairs with site stopped, {} bytes on replica, {} summary bytes, {} ID bytes",
        other.dir.path().join(DATABASE).metadata()?.len(),
        serde_json::to_vec(&s)?.len(),
        32 * s.archived
    );
    Ok(())
}

#[tokio::test]
async fn running_cancelled_and_failed_crawls_do_not_need_a_page_index() -> Result<()> {
    use owc_query::Value::{Integer, Null, Text};
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(
        &net,
        &lookup,
        &server,
        true,
        None,
        crate::test_server::fast_pace(),
    )
    .await?;
    let a = first.service();
    let dir = first.dir.path();
    let _held = a.live_write.lock().await;
    let writing = a.write.lock().await;
    let (cancel, rx) = watch::channel(owc_crawl::Signal::Running);
    let request = request(&server, "feeds.test", 50);
    let logs = Logs::default();
    let mut crawl = Box::pin(crawl_shared(
        &first.fetcher,
        &first.store,
        dir,
        &request,
        rx,
        &logs,
        |_| {
            cancel.send(owc_crawl::Signal::Cancel).unwrap();
        },
    ));
    tokio::select! {
        biased;
        result=&mut crawl=>panic!("finished before fetching: {result:?}"),
        result=sql(dir,PROGRESS)=>{
            let (pending,rows)=result?;
            assert!(!pending);
            assert_eq!(rows[0][4..7],[Text("crawling".into()),Integer(0),Integer(0)]);
            assert_eq!(rows[0][9],Null);
        }
    }
    drop(writing);
    assert_eq!(crawl.await?, CrawlOutcome::Cancelled);
    let cancelled = sql(dir, PROGRESS).await?.1.remove(0);
    assert_eq!(
        cancelled[4..7],
        [Text("cancelled".into()), Integer(1), Integer(0)]
    );
    assert_ne!(cancelled[9], Null);
    fs::write(dir.join("contribution.json"), r#"{"roles":[]}"#)?;
    assert!(first.run(&request, |_| {}).await.is_err());
    let rows = sql(dir, PROGRESS).await?.1;
    assert_eq!(
        rows[0][4..7],
        [Text("failed".into()), Integer(0), Integer(0)]
    );
    assert_ne!(rows[0][9], Null);
    assert_eq!(rows[1], cancelled);
    assert!(fs::read_dir(dir.join("crawls"))?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn another_peer_can_see_a_pending_last_archive_write_without_counting_it() -> Result<()> {
    use owc_query::Value::{Integer, Null, Text};
    let server = TestServer::start().await;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Member::new(
        &net,
        &lookup,
        &server,
        true,
        None,
        crate::test_server::fast_pace(),
    )
    .await?;
    let reader = Peer::new(&net, &lookup).await;
    let a = first.service();
    reader
        .service
        .routes([(first.id(), a.endpoint.addr())].into())?;
    let writing = a.write.lock().await;
    let mut request = request(&server, "size.test", 10);
    request.pattern = Pattern::parse(&format!("http://size.test:{}/terms", server.main))?;
    let mut crawl = Box::pin(first.run(&request, |_| {}));
    let observed = async {
        loop {
            if let Some(db) = owc_crawl::index::Index::read(first.dir.path())?
                && db.summaries()?.iter().any(|s| s.status() == "archiving")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        let mut answer = reader
            .service
            .sql(
                PROGRESS,
                &Readers::new(),
                owc_query::QueryLimits::of_this_machine().unwrap(),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let rows = answer.next_rows().await.unwrap().unwrap();
        assert_eq!(
            rows[0][4..7],
            [Text("archiving".into()), Integer(0), Integer(0)]
        );
        assert_eq!(rows[0][9], Null);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result=&mut crawl=>panic!("unexpected end: {result:?}"),
        result=timeout(Duration::from_secs(10),observed)=>result??,
    }
    drop(writing);
    assert_eq!(crawl.await?.captured, 1);
    Ok(())
}
