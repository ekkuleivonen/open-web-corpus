use super::*;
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

#[track_caller]
fn until(mut done: impl FnMut() -> bool) -> impl Future<Output = Result<()>> {
    let line = std::panic::Location::caller().line();
    async move {
        timeout(WAIT, async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("still waiting at line {line}"))
    }
}

impl Change {
    async fn prepare() -> Result<Self> {
        Self::prepare_in(Network::new(None).unwrap()).await
    }

    async fn prepare_in(mut network: Network) -> Result<Self> {
        network.test_settings.uptime_days = Some([24; 30]);
        let lookup = MemoryLookup::new();
        let (peers, board) = ranked_peers(&network, &lookup, SITE).await?;
        for peer in &peers[..3] {
            peer.service.disk_level.lock().unwrap().slow = Some(true);
        }
        let building: Arc<Mutex<BTreeSet<(usize, String)>>> = Arc::default();
        let order: Vec<_> = peers.iter().map(Peer::id).collect();
        let offers: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(n, id)| {
                let offer = board.iter().find(|p| p.id == id.to_string()).unwrap();
                owc_control::Contribution {
                    disk_bytes: Some([1 << 45, 1 << 43, 1 << 20][n / 3]),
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
                let peers = order.iter().zip(offers).enumerate();
                let peers = peers.map(|(n, (id, offer))| Offer {
                    slow_disk: n < 3,
                    storage: offer.disk_bytes.unwrap(),
                    total_step: total,
                    reliability_step: Some(3),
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
        tokio::time::sleep(Duration::from_millis(500)).await;
        change.settle()?;
        until(|| change.quiet()).await?;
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
            !board.displaced().is_empty() || !self.deaf.lock().unwrap().is_empty()
        })
        .await
    }

    fn listed(&self, n: usize) -> Vec<(String, Option<u32>)> {
        match self.nodes[n].peer.service.has_for_others(vec![]) {
            Reply::Displaced(_, sites) => sites,
            _ => Vec::new(),
        }
    }

    fn settle(&self) -> Result<()> {
        for node in &self.nodes {
            let dir = node.peer.dir.path();
            disk::save(&dir.join("copying.json"), &[false, false])?;
            node.peer.service.keep.resume_copying(dir);
        }
        Ok(())
    }

    fn quiet(&self) -> bool {
        let mut nodes = self.nodes.iter();
        let board = self.nodes[0].peer.service.keep.board();
        nodes.all(|node| !node.peer.service.moving())
            && board.displaced().is_empty()
            && !self.sites.iter().any(|site| board.moving(site))
    }

    fn held(&self, n: usize, sites: &[String]) -> usize {
        let held = |s: &mut Store| sites.iter().filter(|site| s.has_tables(site)).count();
        self.nodes[n].store.with_store(held)
    }

    fn refuse(&self, n: usize, bytes: u64) {
        assert!(!self.nodes[n].peer.service.admits(bytes));
    }

    fn limit(&self, n: usize, room: u64) -> Result<()> {
        let peer = &self.nodes[n].peer;
        Limits {
            disk_bytes: Some(peer.service.used() + room),
            ..Default::default()
        }
        .replace(peer.dir.path())?;
        Ok(())
    }

    async fn miss_a_chunk(&self, site: &str) -> Result<()> {
        let one = [site.to_owned()];
        let (old, new) = (&self.nodes[3], &self.nodes[8]);
        let others: Vec<_> = self.sites.iter().filter(|s| *s != site).cloned().collect();
        self.build(6..8, &self.sites);
        self.build(8..9, &others);
        until(|| self.held(3, &self.sites) == 1 && self.held(8, &others) == others.len()).await?;
        new.peer.service.measure_index().await?;
        self.limit(8, 1)?;
        let capture = prepare_capture(&old.store, &format!("https://{site}/9"), 9);
        old.store.with_store(|s| {
            s.select_storage(site, true)?;
            s.archive_group(&[capture])?;
            s.seal_site(site)
        })?;
        self.build(8..9, &one);
        until(|| self.held(8, &one) == 1).await?;
        self.settle()
    }

    fn chunks(&self, n: usize, site: &str) -> usize {
        let store = &self.nodes[n].store;
        store.with_store(|s| s.known_inputs(site).unwrap().len())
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

    async fn ask(&self) -> Result<bool> {
        let (rows, status) = self.rows(0).await?;
        assert_eq!(rows, self.expected(), "{status}");
        assert!(Self::missing(&status).is_empty(), "{status}");
        Ok(status.is_complete())
    }

    async fn ask_named(&self) -> Result<(Vec<Vec<Value>>, owc_control::QueryStatus)> {
        let run = start(&self.nodes[0].peer, &self.named()).await?;
        let status = run.status.clone();
        Ok((collect(run).await?.0, status))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_answer_is_called_complete_while_all_three_indexers_are_replaced() -> Result<()> {
    let change = Change::prepare().await?;
    assert!(change.ask().await? && change.ask_named().await?.1.is_complete());
    change.apply().await?;
    let stop = Instant::now() + Duration::from_secs(3);
    while Instant::now() < stop {
        assert!(!change.ask().await?);
        let (rows, status) = change.ask_named().await?;
        assert_eq!(rows, [[Value::Integer(2)]], "{status}");
        assert!(status.moving_warning().is_some(), "{status}");
    }
    change.build(6..9, &change.sites);
    let gone = change.wait(3..6, false);
    tokio::pin!(gone);
    loop {
        tokio::select! {
            result = &mut gone => break result?,
            complete = change.ask() => { complete?; }
        }
    }
    change.settle()?;
    until(|| change.quiet()).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(change.ask().await? && change.ask_named().await?.1.is_complete());
    assert!(!change.nodes[3].store.with_store(|s| s.holds_index()));
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }
    let service = &change.nodes[0].peer.service;
    let board = service.keep.board();
    let old: Vec<_> = change.nodes[3..6].iter().map(Node::id).collect();
    let nobody = (0..)
        .map(|n| format!("nobody-{n}.test"))
        .find(|site| {
            let archivers = board.read_archivers(site).into_iter();
            let mut named = archivers.flat_map(|(ask, silent)| [ask, silent].concat());
            !named.any(|id| old.contains(&id))
                && !board.indexes(site).iter().any(|id| old.contains(id))
        })
        .unwrap();
    let asked = service.traffic.lock().unwrap().len();
    let sql = format!("SELECT 1 FROM captures WHERE site='{nobody}'");
    assert!(start(&change.nodes[0].peer, &sql).await.is_err());
    let traffic = service.traffic.lock().unwrap()[asked..].to_vec();
    assert!(!traffic.iter().any(|(id, _)| old.contains(id)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_warns_only_when_its_own_holders_are_moving_data() -> Result<()> {
    let change = Change::prepare().await?;
    let service = &change.nodes[7].peer.service;
    let copying = service.start_copying("other.test", false, true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(change.ask_named().await?.1.is_complete());
    drop(copying);
    let holder = &change.nodes[4].peer.service;
    let _copying = holder.start_copying("other.test", false, true);
    let (rows, status) = change.ask_named().await?;
    assert_eq!(rows, [[Value::Integer(2)]]);
    until(|| {
        let board = change.nodes[0].peer.service.keep.board();
        board.moving(&change.sites[0])
    })
    .await?;
    let reader = status
        .to_string()
        .contains(&change.nodes[4].id().to_string());
    assert!(!reader || status.moving_warning().is_some(), "{status}");
    assert!(change.ask_named().await?.1.moving_warning().is_some());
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
    until(|| {
        !change.nodes[0]
            .peer
            .service
            .keep
            .board()
            .displaced()
            .is_empty()
    })
    .await?;
    change.ask().await?;
    Ok(())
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
async fn a_full_peer_drops_one_spare_segment_first_and_warns_after_a_restart() -> Result<()> {
    let mut change = Change::prepare().await?;
    let (early, late) = change.sites.split_at(SITES / 2);
    change.apply().await?;
    let full = &change.nodes[3];
    let service = &full.peer.service;
    let silent = change.nodes[8].id();
    change.build(6..8, late);
    let noting = service.clone();
    let note = Task(tokio::spawn(async move {
        loop {
            noting.no_answer(silent, noting.renewal_number(silent));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }));
    until(|| {
        let listed = change.listed(3);
        let left = |site: &String| listed.iter().any(|(s, n)| s == site && n.is_some());
        early.iter().all(left) && !late.iter().any(left)
    })
    .await?;
    service.measure_index().await?;
    let file = full.peer.dir.path().join("displaced.json");
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir(&file)?;
    change.limit(3, 1)?;
    change.refuse(3, 2);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        change.held(3, &change.sites),
        SITES,
        "dropped without a record"
    );
    std::fs::remove_dir(&file)?;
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
    let (rows, status) = change.rows(0).await?;
    assert_eq!(rows, change.expected()[early.len()..], "{status}");
    assert!(status.moving_warning().is_some(), "{status}");
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }

    drop(note);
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
    change
        .services
        .lock()
        .unwrap()
        .insert(3, node.peer.service.clone());
    change.nodes.insert(3, node);
    change.offers.lock().unwrap()[8].disk_bytes = Some(1 << 44);
    change.build(6..9, &change.sites);
    until(|| !change.nodes[3].peer.service.has_displaced()).await?;
    change.ask().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_never_replaces_a_confirmation_when_nothing_was_split() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let one = std::slice::from_ref(&change.sites[0]);
    change.miss_a_chunk(&one[0]).await?;
    tokio::time::sleep(Duration::from_secs(16)).await;
    assert_eq!(change.chunks(8, &one[0]), 1);
    assert_eq!(change.held(3, one), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_tables_count_as_moving_until_every_chunk_they_had_is_confirmed() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let site = &change.sites[0];
    change.miss_a_chunk(site).await?;
    let service = &change.nodes[3].peer.service;
    service.measure_index().await?;
    change.limit(3, 1)?;
    until(|| {
        change.refuse(3, 1 << 50);
        change.held(3, &change.sites) == 0
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(change.chunks(8, site), 1);
    assert_eq!(change.listed(3), [(site.clone(), None)]);
    change.limit(8, 1 << 30)?;
    change.nodes[8].peer.service.keep.reconnected();
    until(|| !service.has_displaced()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_displaced_archiver_says_that_it_has_segments_for_others() -> Result<()> {
    let change = Change::prepare().await?;
    let site = &change.sites[0];
    let extra = &change.nodes[7];
    let capture = prepare_capture(&extra.store, &format!("https://{site}/9"), 9);
    change.stop(0..3).await?;
    extra.store.with_store(|s| s.archive_group(&[capture]))?;
    extra.store.with_store(|s| s.seal_site(site))?;
    extra.peer.service.keep.reconnected();
    assert!(extra.peer.service.has_displaced());
    assert!(matches!(
        extra.peer.service.has_for_others(vec![site.clone()]),
        Reply::Displaced(true, has) if has == [(site.clone(), None)]
    ));
    until(|| {
        !change.nodes[4]
            .peer
            .service
            .keep
            .board()
            .displaced()
            .is_empty()
    })
    .await?;
    let run = start(&change.nodes[4].peer, PER_SITE).await?;
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_indexer_confirms_only_the_chunks_it_has_however_many_are_asked() -> Result<()> {
    let change = Change::prepare().await?;
    let site = &change.sites[0];
    let known = change.nodes[3].store.with_store(|s| s.known_inputs(site))?;
    let known: Vec<_> = known
        .iter()
        .map(|f| iroh_blobs::Hash::from_bytes(f.hash))
        .collect();
    let others = (0..9000_u32).map(|n| iroh_blobs::Hash::new(n.to_le_bytes()));
    let asked: Vec<_> = others.chain(known.iter().copied()).collect();
    let service = &change.nodes[0].peer.service;
    let held = service
        .check_held(
            change.nodes[3].id(),
            vec![(site.clone(), asked)],
            Request::IndexedChunks,
        )
        .await?;
    assert_eq!(held[site], known.into_iter().collect());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tables_stay_until_the_open_chunk_is_sealed_and_confirmed() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let site = &change.sites[0];
    let old = &change.nodes[3];
    let capture = prepare_capture(&old.store, &format!("https://{site}/9"), 9);
    old.store.with_store(|s| {
        s.select_storage(site, true)?;
        s.archive_group(&[capture])
    })?;
    change.build(6..9, &change.sites);
    until(|| change.held(3, &change.sites) == 1).await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(change.held(3, std::slice::from_ref(site)), 1);
    old.store.with_store(|s| s.seal_site(site))?;
    old.peer.service.archive_sealed(Some(site));
    until(|| change.held(3, std::slice::from_ref(site)) == 0).await?;
    let run = start(&change.nodes[0].peer, &change.named()).await?;
    assert_eq!(collect(run).await?.0, [[Value::Integer(3)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_warning_survives_when_the_peer_that_gave_it_stops() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply().await?;
    let site = &change.sites[0];
    let old = &change.nodes[3];
    let capture = prepare_capture(&old.store, &format!("https://{site}/9"), 9);
    old.store.with_store(|s| {
        s.select_storage(site, true)?;
        s.archive_group(&[capture])
    })?;
    change.build(6..9, &change.sites);
    let one = std::slice::from_ref(site);
    until(|| change.held(3, &change.sites) == 1 && (4..6).all(|n| change.held(n, one) == 0))
        .await?;
    change.settle()?;
    until(|| {
        let board = change.nodes[0].peer.service.keep.board();
        board.displaced() == [old.id()] && !board.moving(site)
    })
    .await?;
    let _busy = old.peer.service.sql.workers.try_acquire()?;
    let mut run = start(&change.nodes[0].peer, &change.named()).await?;
    assert_eq!(run.workers(), [old.id()]);
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    old.peer.router.shutdown().await?;
    let error = run.next_rows().await.unwrap_err();
    let run = run
        .restart(
            &change.nodes[0].peer.service,
            &change.named(),
            &Default::default(),
            QueryLimits::of_this_machine().unwrap(),
            error,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    assert_eq!(collect(run).await?.0, [[Value::Integer(2)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_warning_that_came_with_the_rows_survives_a_retry() -> Result<()> {
    let change = Change::prepare().await?;
    *change.deaf.lock().unwrap() = 0..1;
    let copying: Vec<_> = change.nodes[3..6]
        .iter()
        .map(|node| node.peer.service.start_copying("other.test", false, true))
        .collect();
    let mut run = start(&change.nodes[0].peer, &change.named()).await?;
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    drop(copying);
    change.settle()?;
    let reader = run.workers()[0];
    let reader = change.nodes.iter().position(|node| node.id() == reader);
    let reader = reader.unwrap();
    change.stop(reader..reader + 1).await?;
    let error = run.next_rows().await.unwrap_err();
    let run = run
        .restart(
            &change.nodes[0].peer.service,
            &change.named(),
            &Default::default(),
            QueryLimits::of_this_machine().unwrap(),
            error,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_with_very_many_segments_for_others_still_answers() -> Result<()> {
    let change = Change::prepare().await?;
    let service = &change.nodes[4].peer.service;
    let names = (0..21_000).map(|n| (format!("site-number-{n}.test"), (1, [(); 0])));
    let names: BTreeMap<_, _> = names.collect();
    disk::save(&service.dir.join("displaced.json"), &names)?;
    service.resume_displaced()?;
    let (rows, status) = change.rows(0).await?;
    assert_eq!(rows, change.expected());
    assert!(status.moving_warning().is_some(), "{status}");
    assert!(
        matches!(status, owc_control::QueryStatus::Holders { answered, expected, .. } if answered == expected),
        "{status}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_counts_nothing_twice_and_keeps_the_old_tables_for_a_while() -> Result<()> {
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
    let half_of =
        |site: &str, n: i64| owc_ranking::segment_of_address(&format!("https://{site}/{n}"), 2);
    let mut divided = change.sites.iter();
    let divided = divided.find(|site| half_of(site, 1) != half_of(site, 2));
    let site = divided.unwrap().clone();
    let moved = [format!("{site}/1")];
    let half = |n: &i64| half_of(&site, *n);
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
        let mut archivers = change.nodes[..3].iter();
        archivers.all(|n| n.store.with_store(segments) == 2)
    })
    .await?;
    change.build(6..9, &moved);
    timeout(WAIT, async {
        while (6..9).any(|n| change.held(n, &moved) == 0) {
            assert!(!ask().await?.1.is_complete());
        }
        anyhow::Ok(())
    })
    .await??;
    let first = change.nodes[6..]
        .iter()
        .map(|n| n.store.with_store(|s| s.known_count(&moved[0])));
    assert!(first.into_iter().all(|count| count != Some(1)));
    assert!(change.listed(3).contains(&(site.clone(), Some(1))));
    until(|| {
        let mut new = change.nodes[6..].iter();
        new.all(|n| n.store.with_store(segments) == 2)
    })
    .await?;
    change.build(6..9, &change.sites);
    until(|| (6..9).all(|n| change.held(n, std::slice::from_ref(&site)) == 1)).await?;
    let built = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        change.held(3, std::slice::from_ref(&site)),
        1,
        "let go too early"
    );
    change.settle()?;
    let board = || change.nodes[0].peer.service.keep.board();
    until(|| !board().moving(&moved[0])).await?;
    let n = (1..).find(|n| half(n) == 1).unwrap();
    let address = format!("SELECT count(*) FROM captures WHERE url='https://{site}/{n}'");
    let run = start(&change.nodes[0].peer, &address).await?;
    assert!(run.status.moving_warning().is_some(), "{}", run.status);
    let also = &change.nodes[0].peer.service;
    let dropped = BTreeMap::from([("other.test", (1, [(); 0]))]);
    disk::save(&also.dir.join("displaced.json"), &dropped)?;
    also.resume_displaced()?;
    until(|| change.nodes[3].peer.service.keep.board().moving(&site)).await?;
    until(|| (3..6).all(|n| change.held(n, &change.sites) == 0)).await?;
    assert!(built.elapsed() >= Duration::from_secs(12));
    let (count, status) = ask().await?;
    assert_eq!(count, Value::Integer(2 * SITES as i64 + 2), "{status}");
    Ok(())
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
    let (mut whole, mut moved) = (0, 0);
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
                peer.service.hand_over().await?;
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
        if status.is_complete() || !lagging {
            assert_eq!(rows.len(), sites.len(), "round {round}: {status}");
            whole += 1;
        }
        previous.clone_from(&board);
    }
    assert!(whole >= 20 && moved >= 20, "{whole} whole, {moved} moved");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_displaced_by_a_fall_from_six_copies_to_three_answer_until_all_have_confirmed()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = Vec::new();
    for n in 1..=8 {
        let key = SecretKey::from_bytes(&[n; 32]);
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    let ids: Vec<_> = peers.iter().map(Peer::id).collect();
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let build = |n: usize| {
        owc_store::build_missing_rows(peers[n].dir.path(), &Default::default())?;
        anyhow::Ok(())
    };
    let refresh = |count: usize| {
        let mut board = offers(&ids[..count]);
        for ((n, offer), store) in board.iter_mut().enumerate().zip(&stores) {
            offer.storage = 1 << 40;
            offer.reliability_step = Some(if n < 6 { 1 } else { 3 });
            offer.total_step = Some(200);
            offer.holds_index = Some(store.with_store(|s| s.holds_index()));
            offer.displaced = peers[n].service.has_displaced();
        }
        for peer in &peers[..count] {
            peer.service.keep.refresh(board.clone());
        }
    };
    refresh(6);
    let keep = |n: usize| &peers[n].service.keep;
    let at = |id: &EndpointId| ids.iter().position(|other| other == id).unwrap();
    let archivers = keep(0).archivers(SITE);
    assert_eq!((archivers.len(), keep(0).indexers(SITE).len()), (6, 6));
    let first = at(&archivers[0]);
    let page = prepare_capture(&stores[first], TERMS, 1);
    stores[first].with_store(|s| s.archive_group(&[page]))?;
    stores[first].with_store(|s| s.seal())?;
    let files = stores[first].with_store(|s| s.sealed_chunks(SITE))?;
    for n in (0..6).filter(|&n| n != first) {
        peers[n].service.follow(SITE, ids[first], false).await?;
    }
    (0..6).try_for_each(build)?;

    refresh(8);
    refresh(8);
    let current: Vec<_> = keep(0).archivers(SITE).iter().map(at).collect();
    assert_eq!(keep(0).indexers(SITE).len(), 3);
    assert!(current.len() == 3 && current.contains(&6) && current.contains(&7));
    let old: Vec<_> = (0..6)
        .filter(|&n| !keep(0).indexers(SITE).contains(&ids[n]) && !current.contains(&n))
        .collect();
    assert!(old.len() >= 4);
    let archives: Vec<_> = (0..6).filter(|n| !current.contains(n)).collect();
    let has = |n: usize, tables: bool| {
        stores[n].with_store(|s| match tables {
            true => s.indexed(SITE),
            false => s.sealed_chunks(SITE).unwrap() == files && !s.transient(SITE),
        })
    };
    let ask = async |asker: usize| {
        for sql in [
            PER_SITE,
            "SELECT count(*) FROM captures WHERE site='example.com'",
        ] {
            let run = start(&peers[asker], sql).await?;
            let status = run.status.clone();
            let rows = collect(run).await?.0;
            assert_eq!(rows[0].last(), Some(&Value::Integer(1)), "{status}");
        }
        anyhow::Ok(())
    };
    for new in [6, 7] {
        for &n in &old {
            peers[n].service.hand_over().await?;
            keep(n)
                .cleanup_index(&peers[n].service, SITE.into())
                .await?;
            assert!(
                has(n, true) && has(n, false),
                "{n} let go before {new} had it"
            );
        }
        ask(old[0]).await?;
        ask(6).await?;
        for &n in current.iter().filter(|&&n| n < 6) {
            for &from in &archives {
                peers[n].service.follow(SITE, ids[from], false).await?;
            }
        }
        for &from in &archives {
            peers[new].service.follow(SITE, ids[from], false).await?;
        }
    }
    let has_tables: Vec<_> = (0..6).map(|n| has(n, true)).collect();
    until(|| archives.iter().all(|&n| !has(n, false))).await?;
    for (n, peer) in peers[..6].iter().enumerate() {
        keep(n).cleanup_index(&peer.service, SITE.into()).await?;
        assert_eq!(has(n, true), has_tables[n], "tables went with the archive");
    }
    ask(6).await?;
    build(6)?;
    build(7)?;
    for (n, peer) in peers[..6].iter().enumerate() {
        peer.service.hand_over().await?;
        keep(n).cleanup_index(&peer.service, SITE.into()).await?;
    }
    for &n in &old {
        assert!(!stores[n].with_store(|s| s.has_site(SITE)));
    }
    refresh(8);
    refresh(8);
    assert!(keep(0).board().displaced().is_empty());
    ask(6).await?;
    Ok(())
}
