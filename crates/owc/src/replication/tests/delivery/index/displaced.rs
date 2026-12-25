use super::*;
use crate::replication::keep::Listed;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Mutex,
    time::Instant,
};

const SITES: usize = 8;
const PER_SITE: &str = "SELECT site, count(*) FROM captures GROUP BY site ORDER BY site";
const WAIT: Duration = Duration::from_secs(30);

struct Change {
    nodes: Vec<Node>,
    network: Network,
    lookup: MemoryLookup,
    offers: Arc<Mutex<Vec<owc_control::Contribution>>>,
    deaf: Arc<Mutex<Range<usize>>>,
    services: Arc<Mutex<Vec<Arc<Replication>>>>,
    building: Arc<Mutex<BTreeSet<(usize, String)>>>,
    sites: Vec<String>,
    _reports: Task,
}

fn grown(offers: &mut [owc_control::Contribution]) {
    for offer in &mut offers[6..] {
        offer.disk_bytes = Some(1 << 45);
    }
}

async fn until(mut done: impl FnMut() -> bool) -> Result<()> {
    timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

impl Change {
    async fn prepare() -> Result<Self> {
        Self::prepare_in(Network::new(None).unwrap()).await
    }

    async fn prepare_in(network: Network) -> Result<Self> {
        let lookup = MemoryLookup::new();
        let (peers, board) = ranked_peers(&network, &lookup, SITE).await?;
        let building: Arc<Mutex<BTreeSet<(usize, String)>>> = Arc::default();
        let order: Vec<_> = peers.iter().map(Peer::id).collect();
        let offers: Vec<_> = order
            .iter()
            .map(|id| {
                let offer = board.iter().find(|p| p.id == id.to_string()).unwrap();
                owc_control::Contribution {
                    disk_bytes: Some(offer.storage.min(owc_ranking::MAX_BYTES)),
                    cpu_millicores: Some(offer.cpu_millicores.min(1_000_000)),
                    memory_bytes: Some(offer.memory_bytes.min(owc_ranking::MAX_BYTES)),
                    ..Default::default()
                }
            })
            .collect();
        let mut after = offers.clone();
        grown(&mut after);
        let boards = [(&offers, 3), (&after, 6)].map(|(offers, indexers)| {
            let boards = [None, Some(0), Some(20), Some(60)].map(|total| {
                let keep = keep::Keep::new();
                let peers = order.iter().zip(offers).map(|(id, offer)| Offer {
                    storage: offer.disk_bytes.unwrap(),
                    total_step: total,
                    ..board
                        .iter()
                        .find(|p| p.id == id.to_string())
                        .unwrap()
                        .clone()
                });
                keep.refresh(peers.collect());
                keep
            });
            (boards, indexers)
        });
        let only =
            |ids: Vec<_>, from: usize| ids.iter().all(|id| order[from..from + 3].contains(id));
        let mut sites: Vec<_> = (0..)
            .map(|i| format!("site-{i}.test"))
            .filter(|site| {
                boards.iter().all(|(boards, indexers)| {
                    boards.iter().all(|keep| {
                        only(keep.archivers(site), 0) && only(keep.indexers(site), *indexers)
                    })
                })
            })
            .take(SITES)
            .collect();
        sites.sort();
        let nodes = peers
            .into_iter()
            .enumerate()
            .map(|(n, peer)| {
                let mut policy = peer.service.rows_policy();
                let building = building.clone();
                let index_site = policy.index_site;
                policy.index_site = Box::new(move |site| {
                    let allowed = || building.lock().unwrap().contains(&(n, site.to_owned()));
                    index_site(site) && (n < 6 || allowed())
                });
                Node::with_rows(peer, &[], policy)
            })
            .collect::<Result<Vec<_>>>()?;
        let offers = Arc::new(Mutex::new(offers));
        let deaf = Arc::new(Mutex::new(0..0));
        let services = nodes.iter().map(|n| n.peer.service.clone()).collect();
        let services: Arc<Mutex<Vec<_>>> = Arc::new(Mutex::new(services));
        let reports = {
            let (offers, deaf) = (offers.clone(), deaf.clone());
            let services = services.clone();
            Task(tokio::spawn(async move {
                let mut heard = BTreeSet::new();
                loop {
                    let services: Vec<Arc<Replication>> = services.lock().unwrap().clone();
                    for (n, service) in services.iter().enumerate() {
                        let offer = offers.lock().unwrap()[n].clone();
                        if service.post_facts(offer) {
                            heard.retain(|&(from, _): &(usize, usize)| from != n);
                        }
                        let report = service.own_peer_report().unwrap();
                        for (to, other) in services.iter().enumerate() {
                            if to != n
                                && !deaf.lock().unwrap().contains(&to)
                                && heard.insert((n, Arc::as_ptr(other) as usize))
                            {
                                let id = service.endpoint.id();
                                other.fleets.admit(id, service.fleets.own).unwrap();
                                other.neighbours.lock().unwrap().connected(id);
                                other.receive_peer_report(id, &report).unwrap();
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }))
        };
        let change = Self {
            nodes,
            network,
            lookup,
            offers,
            deaf,
            services,
            building,
            sites,
            _reports: reports,
        };
        until(|| {
            change.nodes.iter().all(|node| {
                let keep = &node.peer.service.keep;
                change
                    .sites
                    .iter()
                    .all(|site| only(keep.indexers(site), 3) && keep.indexers(site).len() == 3)
            })
        })
        .await?;
        for site in &change.sites {
            for n in 1..=2 {
                change.capture(site, n)?;
            }
            change.seal(site)?;
        }
        change.wait(3..6, true).await?;
        until(|| {
            let mut nodes = change.nodes[3..6].iter();
            nodes.all(|node| !node.peer.service.keep.transferring())
        })
        .await?;
        for node in &change.nodes {
            let dir = node.peer.dir.path();
            disk::save(&dir.join("copying.json"), &[false, false])?;
            node.peer.service.keep.resume_copying(dir);
        }
        Ok(change)
    }

    fn archiver(&self, site: &str) -> &Node {
        let first = self.nodes[0].peer.service.keep.archivers(site)[0];
        self.nodes.iter().find(|node| node.id() == first).unwrap()
    }

    fn capture(&self, site: &str, n: i64) -> Result<()> {
        let store = &self.archiver(site).store;
        let capture = prepare_capture(store, &format!("https://{site}/{n}"), n);
        store.with_store(|s| s.archive_group(&[capture]))?;
        Ok(())
    }

    fn seal(&self, site: &str) -> Result<()> {
        let archive = self.archiver(site);
        archive.store.with_store(|s| s.seal_site(site))?;
        archive.peer.service.archive_sealed(Some(site));
        Ok(())
    }

    async fn apply(&self) -> Result<()> {
        grown(&mut self.offers.lock().unwrap());
        until(|| {
            let deaf = self.deaf.lock().unwrap().clone();
            let hearing = (0..9).filter(|n| !deaf.contains(n));
            hearing.into_iter().all(|n| {
                let service = &self.nodes[n].peer.service;
                self.sites.iter().all(|site| {
                    let new = service.keep.indexers(site);
                    new.iter()
                        .all(|id| self.nodes[6..].iter().any(|node| node.id() == *id))
                })
            })
        })
        .await?;
        until(|| {
            let board = self.nodes[0].peer.service.keep.board();
            board.has_displaced() || !self.deaf.lock().unwrap().is_empty()
        })
        .await
    }

    fn listed(&self, n: usize) -> Vec<Listed> {
        match self.nodes[n].peer.service.can_answer(vec![]) {
            Reply::Indexer { displaced, .. } => displaced,
            _ => Vec::new(),
        }
    }

    fn confirmed(&self, by: usize, n: usize, site: &str) -> bool {
        let id = self.nodes[n].id();
        let mut listed = self.listed(by).into_iter();
        listed.any(|(listed, _, _, ready)| listed == site && ready.contains(&id))
    }

    fn held(&self, n: usize, sites: &[String]) -> usize {
        let held = |s: &mut Store| sites.iter().filter(|site| s.has_tables(site)).count();
        self.nodes[n].store.with_store(held)
    }

    fn refuse(&self, n: usize, bytes: u64) {
        assert!(!self.nodes[n].peer.service.admits(bytes));
    }

    fn build(&self, nodes: std::ops::Range<usize>, sites: &[String]) {
        for n in nodes {
            let sites = sites.iter().map(|site| (n, site.clone()));
            self.building.lock().unwrap().extend(sites);
            self.nodes[n].store.with_store(|s| s.wake_rows());
        }
    }

    fn named(&self) -> String {
        format!(
            "SELECT count(*) FROM captures WHERE site='{}'",
            self.sites[0]
        )
    }

    async fn stop(&self, nodes: std::ops::Range<usize>) -> Result<()> {
        for node in &self.nodes[nodes] {
            node.peer.router.shutdown().await?;
        }
        Ok(())
    }

    async fn wait(&self, nodes: Range<usize>, held: bool) -> Result<()> {
        until(|| {
            self.nodes[nodes.clone()].iter().all(|node| {
                self.sites.iter().all(|site| {
                    let segment = Segment::from_key(site);
                    let ready = owc_store::ReadView::open(node.peer.dir.path(), segment, None)
                        .is_ok_and(|(view, _)| view.ready == 2);
                    let tables = node.store.with_store(|s| s.has_tables(site));
                    if held { ready && tables } else { !tables }
                })
            })
        })
        .await
    }

    async fn rows(&self, from: usize) -> Result<(Vec<Vec<Value>>, owc_control::QueryStatus)> {
        let run = start(&self.nodes[from].peer, PER_SITE).await?;
        let status = run.status.clone();
        Ok((collect(run).await?.0, status))
    }

    fn missing(status: &owc_control::QueryStatus) -> &[String] {
        match status {
            owc_control::QueryStatus::Holders { missing, .. } => missing,
            _ => &[],
        }
    }

    fn expected(&self) -> Vec<Vec<Value>> {
        let sites = self.sites.iter();
        sites
            .map(|site| vec![Value::Text(site.clone()), Value::Integer(2)])
            .collect()
    }

    async fn ask(&self) -> Result<()> {
        let run = start(&self.nodes[0].peer, PER_SITE).await?;
        let status = run.status.clone();
        assert_eq!(collect(run).await?.0, self.expected(), "{status}");
        let owc_control::QueryStatus::Holders {
            answered, expected, ..
        } = status
        else {
            unreachable!()
        };
        let settling = status.indexer_warning().is_some() || answered < expected;
        assert!(Self::missing(&status).is_empty(), "{status}");
        assert!(status.is_complete() || settling, "{status}");
        Ok(())
    }

    async fn ask_named(&self, holder: usize) -> Result<()> {
        let run = start(&self.nodes[0].peer, &self.named()).await?;
        let status = run.status.clone();
        assert_eq!(collect(run).await?.0, [[Value::Integer(2)]], "{status}");
        assert!(status.is_complete(), "{status}");
        let from = self.nodes[holder..holder + 3].iter().map(Node::id);
        assert!(
            from.into_iter()
                .any(|id| status.to_string().contains(&id.to_string())),
            "{status}"
        );
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn answers_stay_complete_while_all_three_indexers_are_replaced() -> Result<()> {
    let change = Change::prepare().await?;
    change.ask().await?;
    assert!((0..9).all(|n| change.listed(n).is_empty()));
    assert!(!change.nodes[0].peer.service.keep.board().has_displaced());
    change.apply().await?;
    let stop = Instant::now() + Duration::from_secs(3);
    while Instant::now() < stop {
        change.ask().await?;
        change.ask_named(3).await?;
    }
    change.build(6..9, &change.sites);
    let gone = change.wait(3..6, false);
    tokio::pin!(gone);
    loop {
        tokio::select! {
            result = &mut gone => break result?,
            result = change.ask() => result?,
        }
    }
    until(|| !change.nodes[0].peer.service.keep.board().has_displaced()).await?;
    change.ask().await?;
    change.ask_named(6).await?;
    assert!((0..9).all(|n| change.listed(n).is_empty()));
    assert!(!change.nodes[3].store.with_store(|s| s.holds_index()));
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }
    let asked = change.nodes[0].peer.service.traffic.lock().unwrap().len();
    let missing = start(
        &change.nodes[0].peer,
        "SELECT 1 FROM captures WHERE site='nobody.test'",
    );
    assert!(missing.await.is_err());
    let traffic = change.nodes[0].peer.service.traffic.lock().unwrap()[asked..].to_vec();
    assert!(
        !traffic
            .iter()
            .any(|(id, _)| change.nodes[3..6].iter().any(|n| n.id() == *id))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn indexers_that_have_not_heard_of_the_change_make_the_answer_incomplete() -> Result<()> {
    let change = Change::prepare().await?;
    *change.deaf.lock().unwrap() = 3..6;
    change.apply().await?;
    let (rows, status) = change.rows(0).await?;
    assert!(rows.len() < SITES);
    assert!(!status.is_complete(), "{status}");
    *change.deaf.lock().unwrap() = 0..0;
    until(|| change.nodes[0].peer.service.keep.board().has_displaced()).await?;
    change.ask().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_displaced_indexer_answers_when_one_stops_halfway() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let mut run = start(&change.nodes[0].peer, PER_SITE).await?;
    let first = change.nodes[3..6]
        .iter()
        .position(|node| node.peer.service.sql.workers.available_permits() < 2)
        .unwrap();
    change.stop(3 + first..4 + first).await?;
    let error = run.next_rows().await.unwrap_err();
    let run = run
        .restart(
            &change.nodes[0].peer.service,
            PER_SITE,
            &Default::default(),
            QueryLimits::of_this_machine().unwrap(),
            error,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let status = run.status.clone();
    assert_eq!(collect(run).await?.0, change.expected(), "{status}");
    assert!(!status.is_complete(), "{status}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_that_lost_its_tables_is_replaced_even_if_it_usually_answers_or_asks() -> Result<()>
{
    let change = Change::prepare().await?;
    change.apply().await?;
    let site = &change.sites[0];
    let usual = change.nodes[0].peer.service.keep.indexers(site)[0];
    let n = (6..9).find(|&n| change.nodes[n].id() == usual).unwrap();
    change.build(n..n + 1, &change.sites[..2]);
    until(|| {
        let board = change.nodes[0].peer.service.keep.board();
        change.held(n, &change.sites[..2]) == 2 && board.peers_for_everything().0.contains(&usual)
    })
    .await?;
    until(|| (3..6).all(|by| change.confirmed(by, n, site))).await?;
    change.building.lock().unwrap().clear();
    let store = &change.nodes[n].store;
    until(|| store.with_store(|s| s.discard_tables(site)).is_ok()).await?;
    for asker in [0, n] {
        let (rows, status) = change.rows(asker).await?;
        assert_eq!(rows, change.expected(), "{status}");
        assert!(!status.is_complete(), "{status}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn confirmations_outlive_other_changes_and_silent_indexers_are_left_alone() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let site = &change.sites[0];
    change.build(6..7, std::slice::from_ref(site));
    until(|| change.confirmed(3, 6, site)).await?;
    let mut heard = change.nodes[3].peer.service.keep.board_view();
    heard.mark_unchanged();
    change.offers.lock().unwrap()[2].disk_bytes = Some(1 << 52);
    until(|| heard.has_changed().unwrap()).await?;
    assert!(change.confirmed(3, 6, site));
    let service = &change.nodes[3].peer.service;
    let silent = change.nodes[8].id();
    until(|| {
        service.no_answer(silent, service.renewal_number(silent));
        !service
            .keep
            .try_now(
                owc_ranking::Job::Index,
                site,
                owc_ranking::Purpose::Handover,
            )
            .0
            .contains(&silent)
    })
    .await?;
    let asked = || {
        let traffic = service.traffic.lock().unwrap();
        traffic.iter().filter(|(id, _)| *id == silent).count()
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = asked();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(asked() <= before + 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_peers_drop_spare_tables_first_and_still_warn_after_a_restart() -> Result<()> {
    let mut change = Change::prepare().await?;
    let (early, late) = change.sites.split_at(SITES / 2);
    change.apply().await?;
    change.build(6..7, late);
    until(|| late.iter().all(|site| change.confirmed(3, 6, site))).await?;
    let service = &change.nodes[3].peer.service;
    service.measure_index().await?;
    Limits {
        disk_bytes: Some(service.used() + 1),
        ..Default::default()
    }
    .save(change.nodes[3].peer.dir.path())?;
    change.refuse(3, 2);
    until(|| change.held(3, late) < late.len() && service.admits(2)).await?;
    assert_eq!(change.held(3, early), early.len());
    assert!(change.held(3, late) >= late.len() - 2);
    change.ask().await?;

    until(|| {
        (3..6).for_each(|n| change.refuse(n, 1 << 50));
        (3..6).all(|n| change.held(n, &change.sites) == 0)
    })
    .await?;
    until(|| (3..6).all(|n| !change.nodes[n].store.with_store(|s| s.holds_index()))).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let early = early.to_vec();
    let late: Vec<_> = change.expected()[early.len()..].to_vec();
    let (rows, status) = change.rows(0).await?;
    assert_eq!(rows, late, "{status}");
    assert_eq!(Change::missing(&status), early, "{status}");
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }

    let Node {
        task,
        _rows: rows,
        store,
        peer,
    } = change.nodes.remove(3);
    change.services.lock().unwrap().remove(3);
    drop((task, rows, store));
    let peer = peer.restart(&change.network, &change.lookup).await;
    let node = Node::new(peer, &[])?;
    assert!(node.peer.service.has_displaced());
    let Reply::Indexer { displaced, .. } = node.peer.service.can_answer(vec![]) else {
        unreachable!()
    };
    let listed: BTreeSet<_> = displaced
        .into_iter()
        .map(|(site, _, tables, _)| (site, tables))
        .collect();
    assert!(
        early
            .iter()
            .all(|site| listed.contains(&(site.clone(), None)))
    );

    change
        .services
        .lock()
        .unwrap()
        .insert(3, node.peer.service.clone());
    change.nodes.insert(3, node);
    change.build(6..9, &change.sites);
    change.wait(6..9, true).await?;
    timeout(WAIT, async {
        loop {
            let (rows, status) = change.rows(0).await?;
            assert_eq!(rows, change.expected());
            if Change::missing(&status).is_empty() {
                return Ok(());
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_indexer_between_two_transfers_never_passes_for_whole() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    change.build(6..9, &change.sites[..1]);
    until(|| (6..9).all(|n| change.held(n, &change.sites[..1]) == 1)).await?;
    for node in &change.nodes[6..] {
        node.peer.service.check_copies(&node.store);
    }
    *change.deaf.lock().unwrap() = 0..9;
    change.stop(3..6).await?;
    let run = start(&change.nodes[0].peer, &change.named()).await?;
    assert!(!run.status.is_complete(), "{}", run.status);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unsure_displaced_indexer_answers_last_and_never_completely() -> Result<()> {
    let change = Change::prepare().await?;
    let service = &change.nodes[3].peer.service;
    let half = &change.sites[0];
    let copying = ["other.test", half].map(|site| service.start_copying(site, false, true));
    change.apply().await?;
    drop(copying);
    for (site, _, tables, _) in change.listed(3) {
        assert_eq!(tables, Some((1, site != *half)), "{site}");
    }
    change.ask().await?;
    let saved = std::fs::read(change.nodes[3].peer.dir.path().join("displaced.json"))?;
    assert!(String::from_utf8_lossy(&saved).contains(half));
    change.stop(4..6).await?;
    let (rows, status) = change.rows(0).await?;
    assert_eq!(rows, change.expected(), "{status}");
    assert_eq!(
        Change::missing(&status),
        std::slice::from_ref(half),
        "{status}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_indexer_confirms_only_the_chunks_it_has() -> Result<()> {
    let change = Change::prepare().await?;
    let site = &change.sites[0];
    let service = &change.nodes[3].peer.service;
    let hashes: Vec<_> = change.nodes[3]
        .store
        .with_store(|s| s.known_inputs(site))?
        .into_iter()
        .map(|file| iroh_blobs::Hash::from_bytes(file.hash))
        .collect();
    let other = iroh_blobs::Hash::new(b"not here");
    for (hashes, ready) in [(hashes.clone(), 1), ([hashes, vec![other]].concat(), 0)] {
        let reply = service.has_tables(vec![(site.clone(), 1, hashes)]).await?;
        assert!(matches!(reply, Reply::Available(sites) if sites.len() == ready));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_never_counts_a_capture_twice_while_tables_move() -> Result<()> {
    let probe = Change::prepare().await?;
    let bytes = probe.sites.iter().map(|site| {
        let files = probe.nodes[3].store.with_store(|s| s.known_inputs(site));
        files.unwrap().iter().map(|file| file.end).sum::<u64>()
    });
    let mut network = Network::new(None).unwrap();
    network.test_settings.segment_archive_bytes = (bytes.max().unwrap() * 3 / 2).try_into()?;
    drop(probe);
    let change = Change::prepare_in(network).await?;
    change.apply().await?;
    let site = change.sites[0].clone();
    let moved = [format!("{site}/1")];
    let half = |n: &i64| owc_ranking::segment_of_address(&format!("https://{site}/{n}"), 2);
    let sql = "SELECT count(*), count(DISTINCT capture_id) FROM captures";
    let ask = || async {
        let run = start(&change.nodes[0].peer, sql).await?;
        let status = run.status.clone();
        let rows = collect(run).await?.0;
        assert_eq!(rows[0][0], rows[0][1], "{status}");
        anyhow::Ok((rows[0][0].clone(), status))
    };
    ask().await?;
    for p in 0..2 {
        let more = 2 - (1..=2).filter(|n| half(n) == p).count();
        for n in (3..).filter(|n| half(n) == p).take(more) {
            change.capture(&site, n)?;
        }
    }
    change.seal(&site)?;
    let segments = |s: &mut Store| s.compacted_count(&site).unwrap();
    until(|| {
        change.nodes[..3]
            .iter()
            .all(|n| n.store.with_store(segments) == 2)
    })
    .await?;
    change.build(6..9, &moved);
    let mut seen = false;
    timeout(WAIT, async {
        while !(6..9).any(|n| change.held(n, &moved) > 0) || !seen {
            let (_, status) = ask().await?;
            seen |= (6..9).any(|n| change.held(n, &moved) > 0) && !status.is_complete();
        }
        anyhow::Ok(())
    })
    .await??;
    until(|| {
        change.nodes[6..]
            .iter()
            .all(|n| n.store.with_store(segments) == 2)
    })
    .await?;
    change.build(6..9, &change.sites);
    let total = Value::Integer(2 * SITES as i64 + 2);
    timeout(WAIT, async {
        loop {
            let (count, status) = ask().await?;
            if status.is_complete() && (6..9).all(|n| change.held(n, &change.sites) == SITES) {
                assert_eq!(count, total, "{status}");
                return anyhow::Ok(());
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_segment_counts_once_under_random_boards() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut random = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % below as u64) as usize
    };
    let mut peers = Vec::new();
    for n in 1..=7 {
        let key = SecretKey::from_bytes(&[n; 32]);
        peers.push(Peer::open(&network, &lookup, tempfile::tempdir()?, key).await);
    }
    let ids: Vec<_> = peers.iter().map(Peer::id).collect();
    let mut board = offers(&ids);
    let sites: Vec<_> = (0..10).map(|n| format!("site-{n}.test")).collect();
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let origin = Peer::new(&network, &lookup).await;
    let store = origin.attach()?;
    let mut chunks = BTreeMap::new();
    for site in &sites {
        let capture = prepare_capture(&store, &format!("https://{site}/"), 1);
        store.with_store(|s| s.archive_group(&[capture]))?;
        let path = store.with_store(|s| s.seal())?.unwrap();
        let file = store.with_store(|s| s.sealed_chunks(site))?[0];
        chunks.insert(site, (file, std::fs::read(path)?));
    }
    let index = |at: usize, site: &String| {
        let (file, bytes) = &chunks[site];
        stores[at].with_store(|s| s.receive_sealed(site, *file, bytes))?;
        owc_store::build_missing_rows(peers[at].dir.path(), &Default::default())?;
        anyhow::Ok(())
    };
    let mut previous = Vec::new();
    let (mut complete, mut moved) = (0, 0);
    for round in 0..40 {
        for offer in &mut board {
            offer.storage = 1 << (30 + next(4));
            offer.not_ready = (next(4) == 0)
                .then_some(owc_ranking::Job::Index)
                .into_iter()
                .collect();
        }
        let lagging = round > 0 && next(3) == 0;
        let old: Vec<_> = peers.iter().map(|_| lagging && next(3) == 0).collect();
        for _ in 0..2 {
            for ((offer, peer), store) in board.iter_mut().zip(&peers).zip(&stores) {
                offer.holds_index = Some(store.with_store(|s| s.holds_index()));
                offer.displaced = peer.service.has_displaced();
            }
            for (peer, old) in peers.iter().zip(&old) {
                let board = if *old { &previous } else { &board };
                peer.service.keep.refresh(Vec::clone(board));
            }
        }
        for site in &sites {
            let current = peers[0].service.keep.indexers(site);
            let has = |at: usize| stores[at].with_store(|s| s.indexed(site));
            if round == 0 {
                for id in &current {
                    index(ids.iter().position(|p| p == id).unwrap(), site)?;
                }
                continue;
            }
            let at = ids.iter().position(|p| *p == current[0]).unwrap();
            moved += usize::from(!has(at));
            if !has(at) && next(5) == 0 {
                index(at, site)?;
            }
        }
        if next(2) == 0 {
            for peer in &peers {
                peer.service.ask_for_tables(sites.clone()).await?;
            }
        }
        let run = start(&peers[next(7)], PER_SITE).await?;
        let status = run.status.clone();
        let rows = collect(run).await?.0;
        let counted: BTreeSet<_> = rows.iter().map(|row| format!("{:?}", row[0])).collect();
        assert_eq!(counted.len(), rows.len());
        assert!(
            rows.iter().all(|row| row[1] == Value::Integer(1)),
            "{rows:?}"
        );
        if !lagging {
            assert!(status.is_complete(), "round {round}: {status}");
        }
        if status.is_complete() {
            assert_eq!(rows.len(), sites.len(), "round {round}: {status}");
            complete += 1;
        }
        previous.clone_from(&board);
    }
    assert!(
        complete >= 20 && moved >= 20,
        "{complete} complete, {moved} moved"
    );
    Ok(())
}
