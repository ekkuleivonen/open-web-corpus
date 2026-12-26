use super::sealed::distributed::{collect, search::build_text, start};
use super::*;
use owc_query::Value;
use owc_ranking::{Offer, segment_key};
use owc_store::RowsBuilder;
use std::collections::{BTreeMap, BTreeSet};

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

fn builders(peers: &[Peer], stores: &[Arc<CrawlStore>]) -> Vec<RowsBuilder> {
    peers
        .iter()
        .zip(stores)
        .map(|(peer, store)| {
            let builder = RowsBuilder::start_with(
                peer.dir.path().into(),
                store.readers().clone(),
                peer.service.rows_policy(),
                |e| panic!("{e}"),
            );
            store.with_store(|s| s.tell_when_changed(builder.waker()));
            builder
        })
        .collect()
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_question_counts_twice_or_shows_an_old_page_while_a_site_grows() -> Result<()> {
    let net = Network::new(None).unwrap();
    let peers = with_archives(&net, &MemoryLookup::new(), 4, 3).await?;
    let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
    let mut board = peers[0].service.keep.board().board.to_vec();
    let seed = std::env::var("OWC_SEED").ok().and_then(|s| s.parse().ok());
    let mut random = Random(seed.unwrap_or(11));
    let work = async {
        let mut count = 1;
        let (mut sent, mut complete, mut failed) = (Vec::new(), 0, 0);
        let mut current = BTreeMap::<String, (i64, String)>::new();
        for round in 0..24 {
            let calm = round % 8 == 7;
            for offer in &mut board {
                offer.no_answer = !calm && random.below(8) == 0;
                if random.below(12) == 0 && !calm {
                    offer.storage = 1 << (20 + random.below(31));
                }
            }
            for (peer, offer) in peers.iter().map(|p| {
                let id = p.id().to_string();
                (
                    p,
                    board.iter().find(|offer| offer.id == id).unwrap().clone(),
                )
            }) {
                let other_version = &peer.service.requests.other_version;
                other_version.store(offer.no_answer, std::sync::atomic::Ordering::Relaxed);
            }
            for peer in &peers {
                peer.service.keep.refresh(board.clone());
            }
            if random.below(2) == 0 {
                let author = &peers[random.below(peers.len())].service;
                if let Ok(raised) = author.raise_segment_count(SITE, count + 1).await {
                    count = raised;
                }
            }
            for _ in 0..3 {
                let author = random.below(peers.len());
                let segment = match random.below(4) {
                    0 => random.below(count as usize) as u32,
                    _ => count - 1,
                };
                let url = format!("https://example.com/{}", random.below(9));
                let at = 1 + sent.len() as i64;
                let page = delivery::prepare_in(&stores[author], &url, at, segment);
                sent.push((author, page, false));
            }
            for _ in 0..5 {
                let at = sent.len() - 1 - random.below(3);
                let (author, page, saved) = &mut sent[at];
                *saved |= peers[*author].service.deliver_capture(page).await.is_ok();
            }
            let mut stuck = Vec::new();
            for _ in 0..if calm { 6 } else { 1 } {
                for (author, page, saved) in sent.iter_mut().filter(|(.., saved)| calm && !saved) {
                    peers[*author].service.deliver_capture(page).await?;
                    *saved = true;
                }
                for peer in &peers {
                    peer.service.repair_segments(SITE, None).await;
                }
                stuck = settle(&peers, &stores, count).await?;
            }
            assert!(stuck.is_empty() || !calm, "round {round}: {stuck:#?}");
            for (_, page, _) in &sent {
                let (url, at) = (page.record().url.clone(), page.record().observed_at);
                let id = owc_store::hex(&page.id());
                let newest = current.entry(url).or_insert((at, id.clone()));
                if newest.0 <= at {
                    *newest = (at, id);
                }
            }
            let asker = &peers[random.below(peers.len())];
            let url = format!("https://example.com/{}", random.below(9));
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
                let Ok((rows, status)) = ask(asker, &sql).await else {
                    assert!(!calm, "round {round}: {sql}");
                    failed += 1;
                    continue;
                };
                let what = format!("round {round}, {count} segments, {sql}: {status}");
                let text = |value: &Value| match value {
                    Value::Text(text) => text.clone(),
                    _ => panic!("{what}"),
                };
                let found: Vec<_> = rows.iter().map(|r| (text(&r[0]), text(&r[1]))).collect();
                let ids: BTreeSet<_> = found.iter().map(|(_, id)| id).collect();
                assert_eq!(ids.len(), found.len(), "{what}");
                if table != "captures" {
                    let urls: BTreeSet<_> = found.iter().map(|(url, _)| url).collect();
                    assert_eq!(urls.len(), found.len(), "{what}");
                }
                if calm {
                    let named = |address: &str| !filter.contains("url") || address == url;
                    let expected: BTreeSet<_> = if table == "captures" {
                        let pages = sent.iter().filter(|(_, page, _)| named(&page.record().url));
                        pages
                            .map(|(_, page, _)| owc_store::hex(&page.id()))
                            .collect()
                    } else {
                        let pages = current.iter().filter(|(address, _)| named(address));
                        pages.map(|(_, (_, id))| id.clone()).collect()
                    };
                    assert_eq!(
                        ids.into_iter().cloned().collect::<BTreeSet<_>>(),
                        expected,
                        "{what}"
                    );
                    complete += 1;
                }
            }
        }
        println!(
            "{count} segments, {} captures, {complete} checked whole, {failed} failed",
            sent.len()
        );
        assert!(count >= 2);
        Ok(())
    };
    running(&peers, work).await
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
        assert_eq!(count, 2);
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
