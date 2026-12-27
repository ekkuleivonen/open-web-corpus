use super::sealed::distributed::{collect, search::build_text, start};
use super::*;
use owc_ranking::{Job, Offer, segment_key};
use owc_sql::Value;
use owc_store::RowsBuilder;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const SITE: &str = "example.com";

pub(super) async fn network(net: &Network, lookup: &MemoryLookup) -> Result<Vec<Peer>> {
    with_archives(net, lookup, 3, 3).await
}

async fn with_archives(
    net: &Network,
    lookup: &MemoryLookup,
    archives: u8,
    indexers: u8,
) -> Result<Vec<Peer>> {
    let mut peers = Vec::new();
    for i in 1..=archives + indexers {
        peers.push(
            Peer::open(
                net,
                lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (i, offer) in board.iter_mut().enumerate() {
        if i < usize::from(archives) {
            offer.cpu_millicores = 0;
            offer.storage = 1 << 50;
        } else {
            offer.storage = 1 << 20;
        }
    }
    for peer in &peers {
        for other in &peers {
            peer.service
                .fleets
                .admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(board.clone());
    }
    let ranks = peers[0].service.keep.archivers(SITE);
    let indexes = peers[0].service.keep.indexers(SITE);
    peers.sort_by_key(|p| ranks.iter().chain(&indexes).position(|id| *id == p.id()));
    Ok(peers)
}

fn builders_with(
    peers: &[Peer],
    stores: &[Arc<CrawlStore>],
    on_error: fn(std::io::Error),
) -> Vec<RowsBuilder> {
    peers
        .iter()
        .zip(stores)
        .map(|(peer, store)| {
            let builder = RowsBuilder::start_with(
                peer.dir.path().into(),
                store.readers().clone(),
                peer.service.rows_policy(),
                on_error,
            );
            store.with_store(|s| s.tell_when_changed(builder.waker()));
            builder
        })
        .collect()
}

fn builders(peers: &[Peer], stores: &[Arc<CrawlStore>]) -> Vec<RowsBuilder> {
    builders_with(peers, stores, |e| panic!("{e}"))
}

fn rank(peers: &[Peer], id: EndpointId) -> usize {
    peers.iter().position(|peer| peer.id() == id).unwrap()
}
async fn grown(limit: u64) -> Result<(Vec<Peer>, Vec<Arc<CrawlStore>>)> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.segment_archive_bytes = limit.try_into()?;
    let peers = network(&net, &MemoryLookup::new()).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    Ok((peers, stores))
}

async fn running(peers: &[Peer], work: impl Future<Output = Result<()>>) -> Result<()> {
    let run = futures::future::join_all(peers.iter().map(|p| p.service.run()));
    tokio::select! {
        _ = run => unreachable!(),
        result = timeout(Duration::from_secs(150), work) => result?,
    }
}

async fn ask(asker: &Peer, sql: &str) -> Result<(Vec<Vec<Value>>, owc_control::QueryStatus)> {
    let run = start(asker, sql).await?;
    let status = run.status.clone();
    Ok((collect(run).await?.0, status))
}

async fn copy(peers: &[Peer], stores: &[Arc<CrawlStore>]) -> Result<()> {
    let count = peers[0].service.segment_count(SITE).await?;
    for key in (0..count).map(|number| segment_key(SITE, number)) {
        for store in stores {
            store.with_store(|s| s.seal_site(&key))?;
        }
        let keep = &peers[0].service.keep;
        let archivers = keep.archivers(&key);
        for peer in peers {
            if archivers.contains(&peer.id()) || keep.indexers(&key).contains(&peer.id()) {
                for id in archivers.iter().filter(|id| **id != peer.id()) {
                    peer.service.follow(&key, *id, false).await?;
                }
            }
        }
    }
    for (peer, store) in peers.iter().zip(stores) {
        owc_store::build_missing_rows(peer.dir.path(), &Default::default())?;
        build_text(peer, store)?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_capture_sent_again_after_the_next_segment_began_counts_once() -> Result<()> {
    let (peers, stores) = grown(1 << 30).await?;
    let work = async {
        let first = delivery::prepare_capture(&stores[5], "https://example.com/first", 1);
        let page = delivery::prepare_capture(&stores[5], "https://example.com/again", 2);
        for capture in [&first, &page] {
            peers[5].service.deliver_capture(capture).await?;
        }
        assert_eq!(peers[0].service.raise_segment_count(SITE, 2).await?, 2);
        for _ in 0..3 {
            peers[5].service.deliver_capture(&page).await?;
        }
        let later = delivery::prepare_in(&stores[5], "https://example.com/later", 3, 1);
        peers[5].service.deliver_capture(&later).await?;
        copy(&peers, &stores).await?;
        for from in ["captures", "captures WHERE site = 'example.com'"] {
            let sql = format!("SELECT count(*), count(DISTINCT capture_id) FROM {from}");
            let (rows, status) = ask(&peers[0], &sql).await?;
            assert_eq!(rows, [vec![Value::Integer(3); 2]], "{from}: {status}");
            assert!(status.is_complete(), "{from}: {status}");
        }
        let both = "SELECT count(*) FROM captures WHERE url IN ('https://example.com/again', 'https://example.com/later')";
        assert_eq!(ask(&peers[0], both).await?.0, [[Value::Integer(2)]]);
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_question_about_current_pages_sees_only_the_newest_across_segments() -> Result<()> {
    let (peers, stores) = grown(1 << 30).await?;
    let work = async {
        peers[0].service.raise_segment_count(SITE, 3).await?;
        let url = "https://example.com/page";
        for (segment, at) in [(0, 1), (2, 3), (1, 2)] {
            let capture = delivery::prepare_in(&stores[5], url, at, segment);
            peers[5].service.deliver_capture(&capture).await?;
        }
        let other = delivery::prepare_in(&stores[5], "https://example.com/other", 9, 1);
        peers[5].service.deliver_capture(&other).await?;
        copy(&peers, &stores).await?;
        let newest = format!("SELECT epoch_ns(observed_at) FROM pages WHERE url = '{url}'")
            .replace("epoch_ns(observed_at)", "CAST(observed_at AS BIGINT)");
        let ranked = "SELECT count(*) FROM (SELECT row_number() OVER (PARTITION BY url ORDER BY observed_at DESC) AS n FROM captures) WHERE n = ";
        for asker in [&peers[0], &peers[4]] {
            assert_eq!(ask(asker, &newest).await?.0, [[Value::Integer(3)]]);
            for (sql, expected) in [
                ("SELECT count(*) FROM pages".to_owned(), 2),
                (
                    "SELECT pages FROM hosts WHERE site = 'example.com'".to_owned(),
                    2,
                ),
                (
                    "SELECT captures FROM hosts WHERE site = 'example.com'".to_owned(),
                    4,
                ),
                (format!("{ranked}1"), 2),
                (format!("{ranked}2"), 1),
                (format!("{ranked}3"), 1),
                ("SELECT count(*) FROM search('cancellation')".to_owned(), 2),
            ] {
                let (rows, status) = ask(asker, &sql).await?;
                assert_eq!(rows, [[Value::Integer(expected)]], "{sql}: {status}");
            }
        }
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_segment_is_followed_by_the_next_and_keeps_its_pages() -> Result<()> {
    let (peers, stores) = grown(2500).await?;
    let _builders = builders(&peers, &stores);
    let work = async {
        let mut kept = Vec::new();
        for n in 0..8 {
            let count = peers[5].service.segment_count(SITE).await?;
            let url = format!("https://example.com/{n}");
            let page = delivery::prepare_in(&stores[5], &url, n, count - 1);
            peers[5].service.deliver_capture(&page).await?;
            let key = segment_key(SITE, count - 1);
            kept.push((key.clone(), page.id()));
            for id in peers[0].service.keep.archivers(&key) {
                stores[rank(&peers, id)].with_store(|s| s.seal_site(&key))?;
                peers[rank(&peers, id)].service.archive_sealed(Some(&key));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let count = peers[5].service.segment_count(SITE).await?;
        assert!((3..=6).contains(&count), "{count}");
        for (key, id) in &kept {
            for at in peers[0].service.keep.archivers(key) {
                let store = &stores[rank(&peers, at)];
                while !store.with_store(|s| {
                    let rows = s.records(&owc_store::Segment::from_key(key));
                    rows.is_ok_and(|rows| rows.iter().any(|row| row.capture_id == *id))
                }) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
        let sql =
            "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'example.com'";
        while ask(&peers[0], sql).await?.0 != [vec![Value::Integer(8); 2]] {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_groups_that_grew_a_site_while_apart_agree_when_they_meet() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = with_archives(&net, &MemoryLookup::new(), 6, 3).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let board = peers[0].service.keep.board().board.to_vec();
    let groups: [Vec<usize>; 2] = [
        (0..peers.len()).filter(|n| n % 2 == 0).collect(),
        (0..peers.len()).filter(|n| n % 2 == 1).collect(),
    ];
    let work = async {
        let mut pages = 0;
        for (group, count) in groups.iter().zip([3, 2]) {
            let known = |id: &String| group.iter().any(|n| peers[*n].id().to_string() == *id);
            let own: Vec<_> = board.iter().filter(|p| known(&p.id)).cloned().collect();
            for n in group {
                peers[*n].service.keep.refresh(own.clone());
            }
            let author = group[0];
            for segment in 0..count {
                let grown = peers[author].service.raise_segment_count(SITE, segment + 1);
                assert_eq!(grown.await?, segment + 1);
                let url = format!("https://example.com/{author}/{segment}");
                let page = delivery::prepare_in(&stores[author], &url, 1, segment);
                peers[author].service.deliver_capture(&page).await?;
                pages += 1;
            }
        }
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        for _ in 0..3 {
            for peer in &peers {
                peer.service.repair_segments(SITE, None).await;
            }
            settle(&peers, &stores, 3).await?;
        }
        for peer in &peers {
            let (record, confirmed) = peer
                .service
                .read_segments(SITE, &peer.service.keep.board())
                .await?;
            assert_eq!((record.count, confirmed), (3, true));
        }
        for from in ["captures", "captures WHERE site = 'example.com'"] {
            let sql = format!("SELECT count(*), count(DISTINCT capture_id) FROM {from}");
            let (rows, status) = ask(&peers[0], &sql).await?;
            assert_eq!(rows, [vec![Value::Integer(pages); 2]], "{from}: {status}");
        }
        Ok(())
    };
    running(&peers, work).await
}

async fn settle(peers: &[Peer], stores: &[Arc<CrawlStore>], count: u32) -> Result<Vec<String>> {
    let mut failed = Vec::new();
    for key in (0..count).map(|number| segment_key(SITE, number)) {
        let keep = &peers[0].service.keep;
        let (archivers, indexers) = (keep.archivers(&key), keep.indexers(&key));
        for (peer, store) in peers.iter().zip(stores) {
            store.with_store(|s| s.seal_open(&key))?;
            if archivers.contains(&peer.id())
                || !store.with_store(|s| s.has_site(&key) && !s.transient(&key))
            {
                continue;
            }
            for id in &archivers {
                let offer = peer.service.keep.offer_sealed(&peer.service, *id, &key);
                if let Err(error) = offer.await {
                    failed.push(format!("offering {key}: {error:#}"));
                }
            }
        }
        for peer in peers {
            if archivers.contains(&peer.id()) || indexers.contains(&peer.id()) {
                for id in archivers.iter().filter(|id| **id != peer.id()) {
                    if let Err(error) = peer.service.follow(&key, *id, false).await {
                        failed.push(format!("following {key}: {error:#}"));
                    }
                }
            }
        }
    }
    for (peer, store) in peers.iter().zip(stores) {
        let build = || owc_store::build_missing_rows(peer.dir.path(), &Default::default());
        build().or_else(|_| build())?;
        build_text(peer, store)?;
    }
    Ok(failed)
}

struct Random(u64);

impl Random {
    fn below(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }
}

#[derive(Clone)]
struct Sent {
    author: usize,
    page: owc_store::SignedCapture,
    confirmed: Option<std::time::Instant>,
}

const NEW: Duration = Duration::from_secs(6);

struct World {
    peers: Vec<Peer>,
    stores: Vec<Arc<CrawlStore>>,
    board: Mutex<Vec<Offer<String>>>,
    sent: Mutex<Vec<Sent>>,
    known: Mutex<BTreeSet<[u8; 32]>>,
    archived: Mutex<BTreeSet<[u8; 32]>>,
    since: Mutex<Vec<std::time::Instant>>,
}

impl World {
    fn tell(&self, at: usize) {
        let mut board = self.board.lock().unwrap();
        for offer in board.iter_mut() {
            let from = |peer: &Peer| peer.id().to_string() == offer.id;
            let from = self.peers.iter().position(from).unwrap();
            let service = &self.peers[from].service;
            offer.holds_index = Some(self.stores[from].with_store(|s| s.holds_index()));
            offer.displaced = service.has_displaced();
            service.check_copies(&self.stores[from]);
            let [archive, index] = service.keep.copying();
            let jobs = [(archive, Job::Archive), (index, Job::Index)];
            let jobs = jobs.into_iter().filter(|(copying, _)| *copying);
            offer.not_ready = jobs.map(|(_, job)| job).collect();
        }
        let keep = &self.peers[at].service.keep;
        let ranks = |keep: &keep::Keep| {
            let keys = (0..16).map(|number| segment_key(SITE, number));
            keys.map(|key| (keep.archivers(&key), keep.indexers(&key)))
                .collect::<Vec<_>>()
        };
        let before = ranks(keep);
        keep.refresh(board.clone());
        if ranks(keep) != before {
            self.since.lock().unwrap()[at] = std::time::Instant::now();
        }
    }

    fn is_new(&self, key: &str) -> bool {
        let latest = keep::Keep::new();
        latest.refresh(self.board.lock().unwrap().clone());
        let since = self.since.lock().unwrap();
        let mut ranked = latest.archivers(SITE);
        ranked.extend(latest.archivers(key));
        ranked.extend(latest.indexers(key));
        self.peers.iter().zip(&*since).any(|(peer, since)| {
            let off = &peer.service.requests.off;
            !off.load(std::sync::atomic::Ordering::Relaxed)
                && ranked.contains(&peer.id())
                && (since.elapsed() < NEW
                    || peer.service.keep.archivers(key) != latest.archivers(key)
                    || peer.service.keep.indexers(key) != latest.indexers(key))
        })
    }

    fn switch(&self, off: &[bool], before: &[bool]) {
        for (at, peer) in self.peers.iter().enumerate() {
            let service = &peer.service;
            let switched = &service.requests.off;
            switched.store(off[at], std::sync::atomic::Ordering::Relaxed);
            let mut near = service.neighbours.lock().unwrap();
            *near = Default::default();
            for (other, _) in self.peers.iter().zip(off).filter(|(_, away)| !**away) {
                if !off[at] && other.id() != peer.id() {
                    near.connected(other.id());
                }
            }
            drop(near);
            service.changed.notify_one();
            if before[at] != off[at] {
                self.since.lock().unwrap()[at] = std::time::Instant::now();
            }
            if before[at] && !off[at] {
                service.keep.reconnected();
            }
        }
    }

    fn look(&self, off: &[bool]) {
        let (mut known, mut archived) = (BTreeSet::new(), BTreeSet::new());
        let sent = self.sent.lock().unwrap().clone();
        let peers = self.peers.iter().zip(&self.stores).zip(off);
        for ((peer, store), _) in peers.filter(|(_, off)| !**off) {
            for segment in store.with_store(|s| s.segments()) {
                let transient = store.with_store(|s| s.transient(&segment.site));
                if let Ok(rows) = store.with_store(|s| s.records(&segment)) {
                    let ids: Vec<_> = rows.into_iter().map(|row| row.capture_id).collect();
                    known.extend(&ids);
                    archived.extend(ids.into_iter().filter(|_| !transient));
                }
                let key = segment.site.clone();
                let mut missing: Vec<_> = sent
                    .iter()
                    .filter(|one| one.page.segment().unwrap().site == key)
                    .map(|one| one.page.id())
                    .filter(|id| !known.contains(id))
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                let guard = store.readers().enter();
                let dir = peer.dir.path();
                let Ok((_, view)) = owc_store::ReadView::open(dir, segment, Some(&guard)) else {
                    continue;
                };
                let ready = |ids| view.ready_captures(&guard, ids).unwrap_or(0);
                match ready(missing.clone()) {
                    0 => missing.clear(),
                    n if n == missing.len() as u64 => (),
                    _ => missing.retain(|id| ready(vec![*id]) == 1),
                }
                known.extend(missing);
            }
        }
        *self.known.lock().unwrap() = known;
        *self.archived.lock().unwrap() = archived;
    }

    fn good_copies(&self) -> Result<BTreeMap<String, Vec<PathBuf>>> {
        let mut good = BTreeMap::<_, Vec<_>>::new();
        for (peer, store) in self.peers.iter().zip(&self.stores) {
            let kept = store.with_store(|s| {
                let sites = s.segments().into_iter().map(|segment| segment.site);
                let files = sites.map(|site| s.sealed_chunks(&site));
                files.collect::<std::io::Result<Vec<_>>>()
            })?;
            for chunk in kept.into_iter().flatten().map(keep::chunk) {
                let path = chunk.path(peer.dir.path());
                if std::fs::read(&path).is_ok_and(|bytes| Hash::new(&bytes) == chunk.hash) {
                    good.entry(chunk.hash.to_string()).or_default().push(path);
                }
            }
        }
        Ok(good)
    }

    fn damage(&self, random: &mut Random) -> Result<bool> {
        let mut good = self.good_copies()?;
        good.retain(|_, copies| copies.len() > 1);
        let Some(copies) = good.values().nth(random.below(good.len().max(1))) else {
            return Ok(false);
        };
        let path = &copies[random.below(copies.len())];
        let mut bytes = std::fs::read(path)?;
        let at = random.below(bytes.len());
        bytes[at] ^= 0xff;
        std::fs::write(path, bytes)?;
        Ok(true)
    }

    fn lost(&self) -> usize {
        let (sent, archived) = (self.sent.lock().unwrap(), self.archived.lock().unwrap());
        let saved = sent.iter().filter(|one| one.confirmed.is_some());
        saved
            .filter(|one| !archived.contains(&one.page.id()))
            .count()
    }

    async fn deliver(&self) -> bool {
        let sent = self.sent.lock().unwrap().clone();
        let mut all = true;
        for (at, one) in sent.iter().enumerate() {
            if one.confirmed.is_none() {
                let service = &self.peers[one.author].service;
                let saved = service.deliver_capture(&one.page).await.is_ok();
                let now = saved.then(std::time::Instant::now);
                self.sent.lock().unwrap()[at].confirmed = now;
                all &= saved;
            }
        }
        all
    }

    async fn check(&self, asker: usize, url: &str) -> Result<(usize, usize, Vec<String>)> {
        let (mut complete, mut asked, mut wrong) = (0, 0, Vec::new());
        for (table, filter) in [
            ("captures", String::new()),
            ("captures", " WHERE site = 'example.com'".to_owned()),
            ("captures", format!(" WHERE url = '{url}'")),
            ("pages", String::new()),
            ("pages", format!(" WHERE url = '{url}'")),
            ("search('cancellation')", String::new()),
            (
                "search('cancellation')",
                " WHERE site = 'example.com'".to_owned(),
            ),
        ] {
            let sql = format!("SELECT url, capture_id FROM {table}{filter}");
            let before = self.sent.lock().unwrap().clone();
            asked += 1;
            let Ok((rows, status)) = ask(&self.peers[asker], &sql).await else {
                continue;
            };
            let text = |value: &Value| match value {
                Value::Text(text) => text.clone(),
                _ => panic!("{sql}"),
            };
            let found: Vec<_> = rows.iter().map(|r| (text(&r[0]), text(&r[1]))).collect();
            let ids: BTreeSet<_> = found.iter().map(|(_, id)| id.clone()).collect();
            let doubled = match table {
                "captures" => ids.len() < found.len(),
                _ => {
                    found
                        .iter()
                        .map(|(url, _)| url)
                        .collect::<BTreeSet<_>>()
                        .len()
                        < found.len()
                }
            };
            if !status.is_complete() {
                continue;
            }
            complete += 1;
            if doubled {
                wrong.push(format!("doubled, {sql}: {status}"));
            }
            let after = self.sent.lock().unwrap().clone();
            let at = |id: &String| {
                let mut all = after.iter().map(|one| &one.page);
                let page = all.find(|page| owc_store::hex(&page.id()) == *id);
                page.unwrap().record().observed_at
            };
            for one in &before {
                let (address, seen) = (&one.page.record().url, one.page.record().observed_at);
                let Some(since) = one.confirmed else { continue };
                let known = self.known.lock().unwrap().contains(&one.page.id());
                if !known || self.is_new(&one.page.segment()?.site) {
                    continue;
                }
                if filter.contains("url") && address != url {
                    continue;
                }
                let has = if table == "captures" {
                    ids.contains(&owc_store::hex(&one.page.id()))
                } else {
                    let mut same = found.iter().filter(|(url, _)| url == address);
                    same.any(|(_, id)| at(id) >= seen)
                };
                if !has {
                    let key = one.page.segment()?.site;
                    wrong.push(format!(
                        "lacks {address} of {seen} in {key}, confirmed {:.1} s ago, {sql}: {status}",
                        since.elapsed().as_secs_f64()
                    ));
                }
            }
        }
        Ok((complete, asked, wrong))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_answer_has_every_confirmed_page_once_while_a_site_grows() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.segment_archive_bytes = 3000.try_into()?;
    net.test_settings.chunk_check_seconds = 3.try_into()?;
    let peers = with_archives(&net, &MemoryLookup::new(), 4, 3).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let _rows = builders_with(&peers, &stores, |e| {
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
    });
    let _text: Vec<_> = peers
        .iter()
        .zip(&stores)
        .map(|(peer, store)| {
            let readers = store.readers().clone();
            owc_store::TextBuilder::start(peer.dir.path().into(), readers, |_| ())
        })
        .collect();
    let board = Mutex::new(peers[0].service.keep.board().board.to_vec());
    let world = World {
        peers,
        stores,
        board,
        sent: Mutex::default(),
        known: Mutex::default(),
        archived: Mutex::default(),
        since: Mutex::new(vec![std::time::Instant::now(); 7]),
    };
    let seed = std::env::var("OWC_SEED").ok().and_then(|s| s.parse().ok());
    let mut random = Random(seed.unwrap_or(11));
    let (peers, stores) = (&world.peers, &world.stores);
    for peer in peers {
        let hurry = &peer.service.keep.hurry;
        hurry.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let work = async {
        let (mut complete, mut asked, mut wrong) = (0, 0, Vec::new());
        let mut damaged = 0;
        let mut off = vec![false; peers.len()];
        let mut lone = None;
        for round in 0..20 {
            let calm = round % 5 == 4;
            let before = off.clone();
            let latest = {
                let latest = keep::Keep::new();
                latest.refresh(world.board.lock().unwrap().clone());
                latest.archivers(SITE)
            };
            if round % 5 == 0 {
                lone = (random.below(2) == 0).then(|| random.below(4));
            }
            for at in 0..peers.len() {
                let id = peers[at].id();
                let archiver = latest.iter().position(|other| *other == id);
                off[at] = match round % 5 {
                    0 if let (Some(lone), Some(at)) = (lone, archiver) => at != lone % 3,
                    2 if lone.is_some() && archiver.is_some() => !off[at],
                    0 | 2 if lone.is_some() => false,
                    0 | 2 => random.below(5) < 2,
                    _ => off[at] && !calm,
                };
                let mut board = world.board.lock().unwrap();
                let id = peers[at].id().to_string();
                let offer = board.iter_mut().find(|offer| offer.id == id).unwrap();
                offer.no_answer = off[at] && (round % 2 == 1 || random.below(2) == 0);
                if round % 5 == 0 && lone.is_none() && random.below(4) == 0 {
                    offer.storage = 1 << (20 + random.below(31));
                }
            }
            world.switch(&off, &before);
            for peer in peers {
                let indexes = peer.service.keep.indexers(SITE).contains(&peer.id());
                let full = !calm && !indexes && random.below(3) == 0;
                delivery::ends::room(peer, if full { 1 } else { 1 << 30 })?;
            }
            for at in 0..peers.len() {
                if round % 2 == 1 || calm || lone.is_some() || random.below(2) == 0 {
                    world.tell(at);
                }
            }
            for peer in peers {
                peer.service.keep.delivery_counts.lock().unwrap().clear();
            }
            if let Some(lone) = lone.filter(|_| round % 5 == 1) {
                let first = &peers[rank(peers, latest[lone % 3])].service;
                if let Ok(count) = first.segment_count(SITE).await {
                    let _ = first.raise_segment_count(SITE, count + 1).await;
                }
            }
            for _ in 0..3 {
                let on: Vec<_> = (0..peers.len()).filter(|at| !off[*at]).collect();
                let Some(&author) = on.get(random.below(on.len().max(1))) else {
                    continue;
                };
                let url = format!("https://example.com/{}", random.below(9));
                let segment = peers[author].service.delivery_count(SITE).await;
                let at = 1 + world.sent.lock().unwrap().len() as i64;
                let segment = segment.unwrap_or(1) - 1;
                world.sent.lock().unwrap().push(Sent {
                    author,
                    page: delivery::prepare_in(&stores[author], &url, at, segment),
                    confirmed: None,
                });
            }
            world.deliver().await;
            for (peer, store) in peers.iter().zip(stores) {
                for segment in store.with_store(|s| s.segments()) {
                    let key = &segment.site;
                    if random.below(2) == 0 && !store.with_store(|s| s.following(key)) {
                        store.with_store(|s| s.seal_site(key))?;
                        peer.service.archive_sealed(Some(key));
                    }
                }
            }
            if !calm && random.below(2) == 0 {
                damaged += usize::from(world.damage(&mut random)?);
            }
            world.look(&off);
            tokio::time::sleep(Duration::from_millis(3000 + random.below(1000) as u64)).await;
            let url = format!("https://example.com/{}", random.below(9));
            let on: Vec<_> = (0..peers.len()).filter(|at| !off[*at]).collect();
            if let Some(&asker) = on.get(random.below(on.len().max(1))) {
                let checked = world.check(asker, &url).await?;
                complete += checked.0;
                asked += checked.1;
                wrong.extend(
                    checked
                        .2
                        .into_iter()
                        .map(|what| format!("round {round}: {what}")),
                );
            }
            let started = std::time::Instant::now();
            let mut waiting = calm;
            while waiting {
                let saved = world.deliver().await;
                world.look(&off);
                (0..peers.len()).for_each(|at| world.tell(at));
                for peer in peers {
                    peer.service.chunks.tried.lock().unwrap().clear();
                }
                let checked = world.check(random.below(peers.len()), &url).await?;
                complete += checked.0;
                asked += checked.1;
                let mended = stores
                    .iter()
                    .all(|store| store.with_store(|s| s.damaged_chunks().is_empty()));
                let settled =
                    saved && mended && world.lost() == 0 && checked.0 == 7 && checked.2.is_empty();
                wrong.extend(
                    checked
                        .2
                        .into_iter()
                        .map(|what| format!("calm {round}: {what}")),
                );
                waiting = !settled;
                if waiting && started.elapsed() > Duration::from_secs(40) {
                    wrong.push(format!(
                        "round {round} did not settle, {} of 7, {} lost, mended {mended}",
                        checked.0,
                        world.lost()
                    ));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
        let count = peers[0].service.segment_count_to_read(SITE).await?;
        println!(
            "{count} segments, {complete} of {asked} answers complete, {} wrong, {damaged} damaged, {} repaired",
            wrong.len(),
            peers
                .iter()
                .map(|p| p.service.chunk_health().repaired)
                .sum::<u64>()
        );
        assert!(wrong.is_empty(), "{wrong:#?}");
        Ok(())
    };
    tokio::select! {
        _ = futures::future::join_all(peers.iter().map(|p| p.service.run())) => unreachable!(),
        result = timeout(Duration::from_secs(270), work) => result?,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_archiver_back_with_an_old_count_does_not_hide_the_newest_segment() -> Result<()> {
    let (peers, stores) = grown(1 << 30).await?;
    let work = async {
        let first = &peers[0].service;
        assert_eq!(first.keep.archivers(SITE)[0], peers[0].id());
        first.raise_segment_count(SITE, 2).await?;
        let away = |away: bool| {
            let other_version = &first.requests.other_version;
            other_version.store(away, std::sync::atomic::Ordering::Relaxed);
        };
        away(true);
        assert_eq!(peers[1].service.raise_segment_count(SITE, 3).await?, 3);
        away(false);
        for segment in 0..3 {
            let url = format!("https://example.com/{segment}");
            let page = delivery::prepare_in(&stores[5], &url, 1, segment);
            peers[5].service.deliver_capture(&page).await?;
        }
        settle(&peers, &stores, 3).await?;
        let sql = "SELECT count(*) FROM captures WHERE site = 'example.com'";
        let (rows, status) = ask(&peers[4], sql).await?;
        assert!(
            rows == [[Value::Integer(3)]] || !status.is_complete(),
            "{rows:?}: {status}"
        );
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_site_grown_by_one_peer_stays_whole_when_two_join_and_the_first_leaves() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.test_settings.segment_archive_bytes = 2500.try_into()?;
    let lookup = MemoryLookup::new();
    let mut peers = Vec::new();
    for i in 1..=3 {
        let key = SecretKey::from_bytes(&[i; 32]);
        peers.push(Peer::open(&net, &lookup, tempfile::tempdir()?, key).await);
    }
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let first = &peers[0].service;
    first.keep.refresh(offers(&[peers[0].id()]));
    let work = async {
        for n in 0..8 {
            let segment = first.segment_count(SITE).await? - 1;
            let url = format!("https://example.com/{n}");
            let page = delivery::prepare_in(&stores[0], &url, n, segment);
            first.deliver_capture(&page).await?;
            let key = segment_key(SITE, segment);
            stores[0].with_store(|s| s.seal_site(&key))?;
            first.begin_next_segment(&key).await?;
        }
        let count = first.segment_count(SITE).await?;
        assert!((3..=6).contains(&count), "{count}");
        let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        for _ in 0..2 {
            for peer in &peers {
                peer.service.repair_segments(SITE, None).await;
            }
            settle(&peers, &stores, count).await?;
        }
        let whole =
            "SELECT count(*), count(DISTINCT capture_id) FROM captures WHERE site = 'example.com'";
        for peer in &peers {
            assert_eq!(peer.service.segment_count_to_read(SITE).await?, count);
            let (rows, status) = ask(peer, whole).await?;
            assert_eq!(rows, [vec![Value::Integer(8); 2]], "{status}");
        }
        let other_version = &first.requests.other_version;
        other_version.store(true, std::sync::atomic::Ordering::Relaxed);
        let away = peers[0].id().to_string();
        board.iter_mut().find(|p| p.id == away).unwrap().no_answer = true;
        for peer in &peers[1..] {
            peer.service.keep.refresh(board.clone());
        }
        for peer in &peers[1..] {
            let (rows, status) = ask(peer, whole).await?;
            assert_eq!(rows, [vec![Value::Integer(8); 2]], "{status}");
        }
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_moved_in_with_a_later_segment_is_counted_before_it_is_confirmed() -> Result<()> {
    let (peers, stores) = grown(1 << 30).await?;
    let work = async {
        for segment in [2, 0, 1] {
            let url = format!("https://example.com/{segment}");
            let page = delivery::prepare_in(&stores[5], &url, 1, segment);
            peers[5].service.deliver_capture(&page).await?;
            assert_eq!(peers[4].service.segment_count_to_read(SITE).await?, 3);
        }
        copy(&peers, &stores).await?;
        let sql = "SELECT count(*) FROM captures WHERE site = 'example.com'";
        let (rows, status) = ask(&peers[4], sql).await?;
        assert_eq!(rows, [[Value::Integer(3)]], "{status}");
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reading_a_signed_count_does_not_wait_for_the_only_silent_archiver() -> Result<()> {
    for silent in 0..3 {
        let (peers, _stores) = grown(1 << 30).await?;
        let work = async {
            peers[0].service.raise_segment_count(SITE, 2).await?;
            peers[silent].service.endpoint.close().await;
            let asker = &peers[4].service;
            let board = asker.keep.board();
            let read = asker.read_segments(SITE, &board);
            let (record, confirmed) = timeout(Duration::from_secs(3), read).await??;
            assert_eq!((record.count, confirmed), (2, true));
            Ok(())
        };
        running(&peers, work).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_grown_site_stays_whole_while_its_holders_are_displaced_and_one_leaves() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = with_archives(&net, &MemoryLookup::new(), 5, 4).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let mut board = peers[0].service.keep.board().board.to_vec();
    let keys: Vec<_> = (0..3).map(|number| segment_key(SITE, number)).collect();
    let share = |board: &mut Vec<Offer<String>>| {
        for offer in board.iter_mut() {
            let at = peers.iter().position(|p| p.id().to_string() == offer.id);
            offer.holds_index = Some(stores[at.unwrap()].with_store(|s| s.holds_index()));
            offer.displaced = peers[at.unwrap()].service.has_displaced();
        }
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
    };
    let ask = async |asker: usize| {
        for filter in ["", " WHERE site = 'example.com'"] {
            let sql = format!("SELECT count(*), count(DISTINCT capture_id) FROM captures{filter}");
            let (rows, status) = ask(&peers[asker], &sql).await?;
            let [Value::Integer(count), Value::Integer(different)] = rows[0][..] else {
                panic!("{status}")
            };
            assert_eq!(count, different, "{status}");
            assert!(count == 6 || !status.is_complete(), "{count}: {status}");
            if count < 6 {
                return Ok(false);
            }
        }
        anyhow::Ok(true)
    };
    let settled = async |board: &mut Vec<Offer<String>>, asker: usize| {
        loop {
            share(board);
            let whole = ask(asker).await?;
            let placed = keys.iter().all(|key| {
                let keep = &peers[asker].service.keep;
                let (archivers, indexers) = (keep.archivers(key), keep.indexers(key));
                peers.iter().zip(&stores).all(|(peer, store)| {
                    if board.iter().all(|offer| offer.id != peer.id().to_string()) {
                        return true;
                    }
                    let archived = store.with_store(|s| s.has_site(key) && !s.transient(key));
                    let indexed = store.with_store(|s| s.indexed(key));
                    archived == archivers.contains(&peer.id())
                        && indexed == indexers.contains(&peer.id())
                })
            });
            if whole && placed {
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let work = async {
        let keep = &peers[0].service.keep;
        let first = &peers[rank(&peers, keep.archivers(SITE)[0])].service;
        first.raise_segment_count(SITE, 3).await?;
        for n in 0..6 {
            let url = format!("https://example.com/{n}");
            let page = delivery::prepare_in(&stores[0], &url, 1, n % 3);
            peers[0].service.deliver_capture(&page).await?;
        }
        assert!(settle(&peers, &stores, 3).await?.is_empty());
        let _builders = builders(&peers, &stores);
        let (archiver, indexer) = (keep.archivers(SITE)[0], keep.indexers(SITE)[0]);
        settled(&mut board, rank(&peers, keep.archivers(SITE)[1])).await?;
        for offer in &mut board {
            if offer.id == archiver.to_string() {
                offer.storage = 1 << 20;
            } else if offer.id == indexer.to_string() {
                offer.cpu_millicores = 0;
            }
        }
        share(&mut board);
        assert!(
            !keep.archivers(SITE).contains(&archiver) && !keep.indexers(SITE).contains(&indexer)
        );
        let leaver = rank(&peers, keep.archivers(SITE)[0]);
        settled(&mut board, leaver).await?;
        let count = peers[rank(&peers, archiver)]
            .dir
            .path()
            .join(format!("pieces/-{SITE}"));
        while count.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let leaving = &peers[leaver].service;
        let mut guard = leaving.leave(peers[leaver].id()).await.unwrap();
        board.retain(|offer| offer.id != peers[leaver].id().to_string());
        share(&mut board);
        loop {
            let owc_control::fleet::Reply::Details(details) = guard.progress().await else {
                panic!()
            };
            if details
                .handover
                .is_some_and(|handover| handover.without_copy == 0)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        leaving.endpoint.close().await;
        let asker = rank(
            &peers,
            peers[(leaver + 1) % 9].service.keep.archivers(SITE)[0],
        );
        settled(&mut board, asker).await?;
        assert_eq!(peers[asker].service.segment_count_to_read(SITE).await?, 3);
        Ok(())
    };
    running(&peers, work).await
}

fn away(peer: &Peer, away: bool) {
    let other_version = &peer.service.requests.other_version;
    other_version.store(away, std::sync::atomic::Ordering::Relaxed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_count_that_only_one_of_three_archivers_could_sign_is_not_used() -> Result<()> {
    let (peers, stores) = grown(1 << 30).await?;
    let work = async {
        let first = &peers[0].service;
        first.raise_segment_count(SITE, 2).await?;
        for segment in [0, 1] {
            let url = format!("https://example.com/early/{segment}");
            let page = delivery::prepare_in(&stores[5], &url, 1, segment);
            peers[5].service.deliver_capture(&page).await?;
        }
        settle(&peers, &stores, 2).await?;
        away(&peers[1], true);
        away(&peers[2], true);
        assert!(first.raise_segment_count(SITE, 3).await.is_err());
        let count = peers[5].service.delivery_count(SITE).await?;
        let mut sent = 2;
        for segment in [count - 1, 2] {
            let url = format!("https://example.com/{segment}");
            let page = delivery::prepare_in(&stores[5], &url, 1, segment);
            sent += i64::from(peers[5].service.deliver_capture(&page).await.is_ok());
        }
        assert!(sent > 2, "the crawl stopped");
        settle(&peers, &stores, 3).await?;
        away(&peers[0], true);
        away(&peers[1], false);
        away(&peers[2], false);
        let sql = "SELECT count(*) FROM captures WHERE site = 'example.com'";
        let (rows, status) = ask(&peers[4], sql).await?;
        assert!(
            rows == [[Value::Integer(sent)]] || !status.is_complete(),
            "{rows:?} of {sent}: {status}"
        );
        assert!(count < 3, "{count}");
        Ok(())
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_keeps_a_later_segment_has_it_counted_when_two_groups_meet() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = with_archives(&net, &MemoryLookup::new(), 6, 4).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let board = peers[0].service.keep.board().board.to_vec();
    let roots = peers[0].service.keep.archivers(SITE);
    let archives = |peer: &Peer| {
        let id = peer.id().to_string();
        board
            .iter()
            .any(|offer| offer.id == id && offer.cpu_millicores == 0)
    };
    let (mut low, mut high) = (Vec::new(), Vec::new());
    for (at, peer) in peers.iter().enumerate() {
        match archives(peer) {
            true if roots.contains(&peer.id()) => low.push(at),
            true => high.push(at),
            false if at % 2 == 0 => low.push(at),
            false => high.push(at),
        }
    }
    let work = async {
        for (group, count) in [(&low, 2), (&high, 3)] {
            let known = |id: &String| group.iter().any(|n| peers[*n].id().to_string() == *id);
            let own: Vec<_> = board.iter().filter(|p| known(&p.id)).cloned().collect();
            for n in group {
                peers[*n].service.keep.refresh(own.clone());
            }
            let author = *group.iter().find(|n| archives(&peers[**n])).unwrap();
            peers[author]
                .service
                .raise_segment_count(SITE, count)
                .await?;
            for segment in 0..count {
                let url = format!("https://example.com/{author}/{segment}");
                let page = delivery::prepare_in(&stores[author], &url, 1, segment);
                peers[author].service.deliver_capture(&page).await?;
            }
        }
        for peer in &peers {
            peer.service.keep.refresh(board.clone());
        }
        let counted = async {
            for id in &roots {
                let root = &peers[rank(&peers, *id)].service;
                while root.segment_count_to_read(SITE).await.ok() != Some(3) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            anyhow::Ok(())
        };
        timeout(Duration::from_secs(40), counted).await?
    };
    running(&peers, work).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_sealed_bytes_fill_a_segment() -> Result<()> {
    let (peers, stores) = grown(2500).await?;
    let work = async {
        for n in 0..6 {
            let url = format!("https://example.com/{n}");
            let page = delivery::prepare_in(&stores[5], &url, n, 0);
            peers[5].service.deliver_capture(&page).await?;
        }
        for sealed in [false, true] {
            for (peer, store) in peers.iter().zip(&stores).take(3) {
                if sealed {
                    store.with_store(|s| s.seal_open(SITE))?;
                }
                peer.service.begin_next_segment(SITE).await?;
            }
            let count = peers[5].service.segment_count(SITE).await?;
            assert_eq!(count, 1 + u32::from(sealed));
        }
        Ok(())
    };
    running(&peers, work).await
}
