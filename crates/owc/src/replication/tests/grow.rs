use super::sealed::distributed::{collect, search::build_text, start};
use super::*;
use owc_query::Value;
use owc_ranking::segment_key;
use owc_store::RowsBuilder;

const SITE: &str = "example.com";

pub(super) async fn network(net: &Network, lookup: &MemoryLookup) -> Result<Vec<Peer>> {
    with_archives(net, lookup, 3).await
}

async fn with_archives(net: &Network, lookup: &MemoryLookup, archives: u8) -> Result<Vec<Peer>> {
    let mut peers = Vec::new();
    for i in 1..=archives + 3 {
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
        result = timeout(Duration::from_secs(50), work) => result?,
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
