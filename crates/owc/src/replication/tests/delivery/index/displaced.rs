use super::*;
use std::{
    collections::BTreeSet,
    sync::{Mutex, atomic::AtomicBool},
    time::Instant,
};

const SITES: usize = 12;
const PER_SITE: &str = "SELECT site, count(*) FROM captures GROUP BY site ORDER BY site";

struct Change {
    nodes: Vec<Node>,
    after: Vec<Offer<String>>,
    building: Arc<Mutex<BTreeSet<(usize, String)>>>,
    sites: Vec<String>,
}

impl Change {
    async fn prepare() -> Result<Self> {
        Self::prepare_in(Network::new(None).unwrap()).await
    }

    async fn prepare_in(network: Network) -> Result<Self> {
        let (peers, before) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        let building: Arc<Mutex<BTreeSet<(usize, String)>>> = Arc::default();
        let ids: Vec<_> = peers.iter().map(|p| p.id().to_string()).collect();
        let mut after = before.clone();
        for (old, new) in ids[3..6].iter().zip(&ids[6..]) {
            let at = |id: &String| before.iter().position(|p| p.id == *id).unwrap();
            for (to, from) in [(at(old), at(new)), (at(new), at(old))] {
                after[to] = Offer {
                    id: before[to].id.clone(),
                    fleet: before[to].fleet.clone(),
                    ..before[from].clone()
                };
            }
        }
        let order: Vec<_> = peers.iter().map(Peer::id).collect();
        let [then, now] = [&before, &after].map(|board| {
            let keep = keep::Keep::new();
            keep.refresh(board.clone());
            keep
        });
        let only =
            |ids: Vec<_>, from: usize| ids.iter().all(|id| order[from..from + 3].contains(id));
        let mut sites: Vec<_> = (0..)
            .map(|i| format!("site-{i}.test"))
            .filter(|site| {
                only(then.archivers(site), 0)
                    && only(now.archivers(site), 0)
                    && only(then.indexers(site), 3)
                    && only(now.indexers(site), 6)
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
                Node::with_rows(peer, &before, policy)
            })
            .collect::<Result<Vec<_>>>()?;
        for site in &sites {
            let first = nodes[0].peer.service.keep.archivers(site)[0];
            let archive = nodes.iter().find(|node| node.id() == first).unwrap();
            for n in 1..=2 {
                let url = format!("https://{site}/{n}");
                let capture = prepare_capture(&archive.store, &url, n);
                archive.store.with_store(|s| s.archive_group(&[capture]))?;
            }
            archive.store.with_store(|s| s.seal_site(site))?;
            archive.peer.service.archive_sealed(Some(site));
        }
        let change = Self {
            nodes,
            after,
            building,
            sites,
        };
        change.wait(3..6, true).await?;
        timeout(Duration::from_secs(60), async {
            while change.nodes[3..6].iter().any(|node| {
                let service = &node.peer.service;
                let mut sites = change.sites.iter();
                sites.any(|site| service.still_copying(&node.store, site))
            }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok(change)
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

    fn apply(&self) {
        for node in &self.nodes {
            node.peer.service.keep.refresh(self.after.clone());
        }
    }

    async fn wait(&self, nodes: std::ops::Range<usize>, held: bool) -> Result<()> {
        timeout(Duration::from_secs(30), async {
            while !self.nodes[nodes.clone()].iter().all(|node| {
                self.sites.iter().all(|site| {
                    let segment = owc_store::Segment::from_key(site);
                    let ready = owc_store::ReadView::open(node.peer.dir.path(), segment, None)
                        .is_ok_and(|(view, _)| view.ready == 2);
                    let tables = node.store.with_store(|s| s.has_tables(site));
                    if held { ready && tables } else { !tables }
                })
            }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok(())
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
        assert!(status.is_complete(), "{status}");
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
    let quiet = || {
        change
            .nodes
            .iter()
            .all(|node| match node.peer.service.can_answer(vec![]) {
                Reply::Available(sites) => sites.is_empty(),
                Reply::Indexer { displaced, .. } => displaced.is_empty(),
                _ => false,
            })
    };
    assert!(quiet());
    change.apply();
    assert!(!quiet());
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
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
    change.wait(6..9, true).await?;
    change.ask().await?;
    change.ask_named(6).await?;
    assert!(quiet());
    let displaced = &change.nodes[3..6];
    ends::wait_for(&displaced[0].store, |s| !s.holds_index()).await?;
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_displaced_indexer_answers_when_one_stops_halfway() -> Result<()> {
    let change = Change::prepare().await?;
    change.apply();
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
async fn a_full_peer_first_drops_the_tables_that_others_can_answer_for() -> Result<()> {
    let change = Change::prepare().await?;
    let full = &change.nodes[3];
    let service = &full.peer.service;
    let (early, late) = change.sites.split_at(SITES / 2);
    change.apply();
    change.build(6..7, late);
    timeout(Duration::from_secs(30), async {
        while !matches!(
            service.can_answer(vec![]),
            Reply::Indexer { displaced: groups, .. } if groups.iter().any(|(ready, sites)| ready.len() == 2 && sites == late)
        ) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    let held = |node: &Node, sites: &[String]| {
        node.store
            .with_store(|s| sites.iter().filter(|site| s.has_tables(site)).count())
    };
    service.measure_index().await?;
    Limits {
        disk_bytes: Some(service.used() + 1),
        ..Default::default()
    }
    .save(full.peer.dir.path())?;
    assert!(!service.admits(2));
    timeout(Duration::from_secs(30), async {
        while held(full, late) == late.len() || !service.admits(2) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    assert_eq!(held(full, early), early.len());
    assert!(held(full, late) >= late.len() - 2);
    change.ask().await?;

    for node in &change.nodes[3..6] {
        assert!(!node.peer.service.admits(1 << 50));
    }
    timeout(Duration::from_secs(30), async {
        while change.nodes[3..6]
            .iter()
            .any(|node| held(node, &change.sites) > 0)
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    let run = start(&change.nodes[0].peer, PER_SITE).await?;
    let status = run.status.clone();
    assert_eq!(
        collect(run).await?.0,
        change.expected()[early.len()..],
        "{status}"
    );
    assert!(
        matches!(&status, owc_control::QueryStatus::Holders { missing, .. } if missing == early),
        "{status}"
    );
    assert!(!status.is_complete());
    for node in &change.nodes[..3] {
        assert!(change.sites.iter().all(|site| {
            node.store
                .with_store(|s| s.sealed_chunks(site).unwrap().len() == 1)
        }));
    }
    change.build(6..9, &change.sites);
    change.wait(6..9, true).await?;
    timeout(Duration::from_secs(30), async {
        loop {
            let run = start(&change.nodes[0].peer, PER_SITE).await?;
            let complete = run.status.is_complete();
            assert_eq!(collect(run).await?.0, change.expected());
            if complete {
                return Ok(());
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_half_copied_indexer_never_counts_as_ready() -> Result<()> {
    let change = Change::prepare().await?;
    let site = &change.sites[0];
    let old = &change.nodes[3];
    let service = &old.peer.service;
    let hashes: Vec<_> = old
        .store
        .with_store(|s| s.known_inputs(site))?
        .into_iter()
        .map(|file| iroh_blobs::Hash::from_bytes(file.hash))
        .collect();
    let mut asked = hashes.clone();
    asked.push(iroh_blobs::Hash::new(b"not here"));
    let ask = |hashes| service.indexed_chunks(vec![(site.clone(), hashes)]);
    let Reply::Staying(held) = ask(asked.clone()).await? else {
        unreachable!()
    };
    assert_eq!(held, [(site.clone(), hashes.clone())]);
    let copying = service.start_copying(site, false, true).unwrap();
    let Reply::Staying(held) = ask(hashes.clone()).await? else {
        unreachable!()
    };
    assert!(held.is_empty());
    assert!(matches!(
        service.can_answer(vec![site.clone()]),
        Reply::Partial { copying, .. } if copying == std::slice::from_ref(site)
    ));
    drop(copying);
    change.apply();
    assert!(matches!(
        service.can_answer(vec![]),
        Reply::Indexer { displaced, unsure, .. }
            if unsure == std::slice::from_ref(site)
                && displaced.iter().any(|(ready, sites)| ready.is_empty() && sites == &unsure)
    ));
    change.ask().await?;
    change.stop(4..6).await?;
    let run = start(&change.nodes[0].peer, PER_SITE).await?;
    let status = run.status.to_string();
    assert!(
        status.contains(&format!("Missing sites: {site}. ")),
        "{status}"
    );
    assert_eq!(collect(run).await?.0, change.expected());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_that_restarted_while_copying_is_unsure_of_its_displaced_tables() -> Result<()> {
    for interrupted in [false, true] {
        let change = Change::prepare().await?;
        let service = &change.nodes[3].peer.service;
        disk::save(
            &change.nodes[3].peer.dir.path().join("copying.json"),
            &[false, interrupted],
        )?;
        service.keep.resume_copying(change.nodes[3].peer.dir.path());
        change.apply();
        let Reply::Indexer { unsure, .. } = service.can_answer(vec![]) else {
            unreachable!()
        };
        assert_eq!(unsure.len(), if interrupted { SITES } else { 0 });
        change.ask().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_site_on_a_half_copied_indexer_is_incomplete() -> Result<()> {
    let change = Change::prepare().await?;
    let _copying: Vec<_> = change.nodes[3..6]
        .iter()
        .map(|node| {
            let service = &node.peer.service;
            service.start_copying(&change.sites[0], false, true)
        })
        .collect();
    let run = start(&change.nodes[0].peer, &change.named()).await?;
    assert!(!run.status.is_complete(), "{}", run.status);
    assert_eq!(collect(run).await?.0, [[Value::Integer(2)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tables_from_before_a_split_are_dropped_and_never_counted_twice() -> Result<()> {
    let probe = Change::prepare().await?;
    let bytes = probe.sites.iter().map(|site| {
        let files = probe.nodes[3].store.with_store(|s| s.known_inputs(site));
        files.unwrap().iter().map(|file| file.end).sum::<u64>()
    });
    let mut network = Network::new(None).unwrap();
    network.test_settings.segment_archive_bytes = (bytes.max().unwrap() * 3 / 2).try_into()?;
    drop(probe);
    let change = Change::prepare_in(network).await?;
    change.apply();
    let site = &change.sites[0];
    let first = change.nodes[0].peer.service.keep.archivers(site)[0];
    let archive = change.nodes.iter().find(|n| n.id() == first).unwrap();
    archive.peer.service.raise_segment_count(site, 2).await?;
    for node in &change.nodes[3..6] {
        ends::wait_for(&node.store, |s| !s.has_tables(site)).await?;
        assert!(
            change.sites[1..]
                .iter()
                .all(|site| { node.store.with_store(|s| s.has_tables(site)) })
        );
    }
    let run = start(&change.nodes[0].peer, PER_SITE).await?;
    let status = run.status.to_string();
    assert!(!run.status.is_complete());
    assert!(
        status.contains(&format!("Missing sites: {site}. ")),
        "{status}"
    );
    assert_eq!(collect(run).await?.0, change.expected()[1..]);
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
    let index = |at: usize, site: &str| {
        let capture = prepare_capture(&stores[at], &format!("https://{site}/"), 1);
        stores[at].with_store(|s| s.archive_group(&[capture]))?;
        stores[at].with_store(|s| s.seal_site(site))?;
        owc_store::build_missing_rows(peers[at].dir.path(), &AtomicBool::new(false))?;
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
        for peer in &peers {
            let old = lagging && next(3) == 0;
            let board = if old { &previous } else { &board };
            peer.service.keep.refresh(Vec::clone(board));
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
