use super::*;
use std::{sync::atomic::AtomicBool, time::Instant};

const SITES: usize = 12;
const PER_SITE: &str = "SELECT site, count(*) FROM captures GROUP BY site ORDER BY site";

struct Change {
    nodes: Vec<Node>,
    after: Vec<Offer<String>>,
    paused: Arc<AtomicBool>,
    sites: Vec<String>,
    _checks: Vec<Task>,
}

impl Change {
    async fn prepare() -> Result<Self> {
        let network = Network::new(None).unwrap();
        let (peers, before) = ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        let paused = Arc::new(AtomicBool::new(true));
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
                policy.pause_indexing = (n >= 6).then(|| paused.clone());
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
        let checks = nodes.iter().map(|node| {
            let service = node.peer.service.clone();
            let store = node.store.clone();
            Task(tokio::spawn(async move {
                loop {
                    service.check_copies(&store);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }))
        });
        let change = Self {
            _checks: checks.collect(),
            nodes,
            after,
            paused,
            sites,
        };
        change.wait(3..6, true).await?;
        Ok(change)
    }

    fn apply(&self) {
        for node in &self.nodes {
            node.peer.service.keep.refresh(self.after.clone());
        }
    }

    async fn wait(&self, nodes: std::ops::Range<usize>, held: bool) -> Result<()> {
        timeout(Duration::from_secs(10), async {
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

    async fn ask(&self) -> Result<()> {
        let run = start(&self.nodes[0].peer, PER_SITE).await?;
        let status = run.status.clone();
        let rows = collect(run).await?.0;
        let expected: Vec<_> = self
            .sites
            .iter()
            .map(|site| vec![Value::Text(site.clone()), Value::Integer(2)])
            .collect();
        assert_eq!(rows, expected, "{status}");
        assert!(status.is_complete(), "{status}");
        Ok(())
    }

    async fn ask_named(&self, holder: usize) -> Result<()> {
        let site = &self.sites[0];
        let sql = format!("SELECT count(*) FROM captures WHERE site='{site}'");
        let run = start(&self.nodes[0].peer, &sql).await?;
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
    change.apply();
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        change.ask().await?;
        change.ask_named(3).await?;
    }
    change.paused.store(false, Ordering::Relaxed);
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
