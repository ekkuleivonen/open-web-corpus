use super::{Peer as Node, *};
use crate::test_server::TestServer;
use owc_crawl::{CEILING, CrawlRequest, Ending, Pattern, Report};
use owc_store::{Segment, Store, Stored};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use url::Url;

impl TestServer {
    pub fn pattern(&self, text: &str) -> String {
        let (host, path) = text.split_once('/').unwrap_or((text, ""));
        format!("http://{host}:{}/{path}", self.main)
    }

    pub fn url(&self, host_and_path: &str) -> Url {
        let (host, path) = host_and_path.split_once('/').unwrap_or((host_and_path, ""));
        Url::parse(&format!("http://{host}:{}/{path}", self.main)).unwrap()
    }

    pub async fn expected(&self, pattern: &str, from: Option<&str>) -> Value {
        let mut target = format!(
            "/expected?pattern={pattern}&port={}&fingerprints=1",
            self.main
        );
        if let Some(from) = from {
            target.push_str(&format!("&from={from}"));
        }
        serde_json::from_str(&self.control_get(&target).await).unwrap()
    }

    async fn crawl(
        &self,
        peer: &mut Peer,
        pattern: &str,
        from: Option<&str>,
        limit: u64,
    ) -> io::Result<Report> {
        let request = CrawlRequest {
            pattern: Pattern::parse(&self.pattern(pattern)).unwrap(),
            from: from.map(|from| self.url(from)),
            limit,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let service = &peer.node.service;
        let result = tokio::select! {
            result = service.register(&request, tx) => result,
            _ = async {
                while rx.recv().await.is_some() {}
                std::future::pending::<()>().await
            } => unreachable!(),
        };
        result.map_err(io::Error::other)
    }
}

struct Peer {
    node: Node,
    store: Arc<CrawlStore>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    async fn new(server: &TestServer) -> Self {
        Self::with_fetcher(server.fetcher()).await
    }

    async fn with_fetcher<L: owc_fetcher::Lookup, C: owc_fetcher::AddressCheck>(
        fetcher: owc_fetcher::Fetcher<L, C>,
    ) -> Self {
        Self::on_network(Network::new(None).unwrap(), fetcher).await
    }

    async fn on_network<L: owc_fetcher::Lookup, C: owc_fetcher::AddressCheck>(
        net: Network,
        fetcher: owc_fetcher::Fetcher<L, C>,
    ) -> Self {
        let node = Node::new(&net, &MemoryLookup::new()).await;
        node.service.keep.refresh(offers(&[node.id()]));
        node.service.enable_crawling(Arc::new(fetcher));
        let store = Arc::new(CrawlStore::new(
            Store::open(node.dir.path()).unwrap(),
            owc_store::Readers::new(),
        ));
        node.service.writer.set(Arc::downgrade(&store)).unwrap();
        let service = node.service.clone();
        let task = tokio::spawn(async move { service.run().await });
        Self { node, store, task }
    }

    fn stored(&self, site: &str) -> Vec<Stored> {
        self.store
            .with_store(|s| s.captures(&Segment::from_key(site)))
            .unwrap()
    }
}

fn addresses(value: &Value) -> BTreeSet<String> {
    value["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|address| address.as_str().unwrap().to_owned())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unflagged(captures: &[owc_store::Stored]) -> BTreeSet<String> {
    captures
        .iter()
        .filter(|stored| stored.record.flag.is_none())
        .map(|stored| stored.record.url.clone())
        .collect()
}

fn requested(log: &[Value]) -> Vec<String> {
    log.iter()
        .filter(|line| line["listener"] == "main")
        .map(|line| {
            format!(
                "{}{}",
                line["host"].as_str().unwrap(),
                line["target"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test]
async fn a_from_key_is_captured_exactly_as_the_test_server_expects() {
    from_key("small.co.uk").await;
}

#[tokio::test]
#[ignore]
async fn a_crawl_of_the_hundred_thousand_page_host_captures_every_page_once() {
    from_key("big.test").await;
}

async fn from_key(site: &str) {
    let pattern = format!("*.{site}/*");
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    let report = server
        .crawl(&mut peer, &pattern, None, CEILING)
        .await
        .unwrap();
    let expected = server.expected(&pattern, None).await;
    let captures = peer.stored(site);
    assert_eq!(report.ending, Ending::Finished);
    assert_eq!(report.captured, captures.len() as u64);
    assert_eq!(unflagged(&captures), addresses(&expected));
    assert_eq!(captures.len(), addresses(&expected).len());
    let fingerprints: BTreeMap<String, String> = expected["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["sha256"].as_array().unwrap())
        .map(|(address, sha)| {
            (
                address.as_str().unwrap().to_owned(),
                sha.as_str().unwrap().to_owned(),
            )
        })
        .collect();
    for capture in &captures {
        let fingerprint = capture.record.fingerprint.as_ref().unwrap();
        assert_eq!(
            hex(fingerprint.as_ref()),
            fingerprints[&capture.record.url],
            "{}",
            capture.record.url
        );
    }
    assert_eq!(
        peer.store.with_store(|s| s.verify()).unwrap(),
        report.captured
    );
    let log = server.log().await;
    let requests = requested(&log);
    assert_eq!(requests.len(), captures.len(), "each page is fetched once");
    assert!(
        requests
            .iter()
            .all(|request| !request.starts_with("other.test"))
    );
    assert!(log.iter().all(|line| line["listener"] == "main"));
}

#[tokio::test]
async fn the_links_in_sitemaps_and_feeds_are_followed() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    let report = server
        .crawl(&mut peer, "feeds.test/*", None, CEILING)
        .await
        .unwrap();
    assert_eq!(report.ending, Ending::Finished);
    let expected: BTreeSet<String> = [
        "/",
        "/sitemap-index.xml",
        "/sitemap.xml",
        "/plain-sitemap.xml",
        "/atom.xml",
        "/rss2.xml",
        "/rss1.rdf",
        "/from/sitemap/1",
        "/from/sitemap/2",
        "/from/plain-sitemap/1",
        "/from/atom/1",
        "/from/rss2/1",
        "/from/rss1/1",
    ]
    .iter()
    .map(|path| server.url(&format!("feeds.test{path}")).to_string())
    .collect();
    let captures = peer.stored("feeds.test");
    assert_eq!(unflagged(&captures), expected);
    assert_eq!(captures.len(), expected.len());
}

#[tokio::test]
async fn a_missing_single_address_is_one_failed_capture_and_nothing_else() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    let report = server
        .crawl(&mut peer, "small.co.uk/nope", None, CEILING)
        .await
        .unwrap();
    assert_eq!(report.captured, 1);
    let requests = requested(&server.log().await);
    assert_eq!(requests, [format!("small.co.uk:{}/nope", server.main)]);
}

#[tokio::test]
async fn a_crawl_that_never_ends_stops_at_its_limit_and_says_so() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    let report = server
        .crawl(
            &mut peer,
            "trap.test/*",
            Some("trap.test/calendar/2026/12/"),
            40,
        )
        .await
        .unwrap();
    assert_eq!(report.ending, Ending::Capped);
    assert_eq!(report.captured, 40);
    assert_eq!(peer.stored("trap.test").len(), 40);
    assert_eq!(requested(&server.log().await).len(), 40);
}

#[tokio::test]
async fn a_chain_of_redirects_is_followed_and_each_hop_names_the_one_before() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    server
        .crawl(
            &mut peer,
            "status.test/redirect/*",
            Some("status.test/redirect/chain/3"),
            CEILING,
        )
        .await
        .unwrap();
    server
        .crawl(
            &mut peer,
            "status.test/redirect/loop/*",
            Some("status.test/redirect/loop/a"),
            CEILING,
        )
        .await
        .unwrap();
    let captures = peer.stored("status.test");
    let by_url: BTreeMap<&str, &owc_store::Stored> = captures
        .iter()
        .map(|stored| (stored.record.url.as_str(), stored))
        .collect();
    for (hop, before) in [("chain/2", "chain/3"), ("chain/1", "chain/2")] {
        let hop = &by_url[server.url(&format!("status.test/redirect/{hop}")).as_str()];
        let before = &by_url[server
            .url(&format!("status.test/redirect/{before}"))
            .as_str()];
        assert_eq!(
            hop.record.follows.as_ref().map(|id| *id.as_ref()),
            Some(before.capture_id)
        );
    }
    let loop_hops = captures
        .iter()
        .filter(|stored| stored.record.url.contains("/loop/"))
        .count();
    assert_eq!(loop_hops, 2);
}

#[tokio::test]
async fn the_archive_keeps_gzip_as_sent_and_no_body_of_a_binary_or_interrupted_response() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    for pattern in [
        "size.test/gzip",
        "formats.test/paper.pdf",
        "size.test/wrong-length/more",
    ] {
        server.crawl(&mut peer, pattern, None, 1).await.unwrap();
    }
    let captures = peer.stored("size.test");
    let gzip = &captures[0];
    assert!(gzip.record.body_sha256.is_some());
    assert_ne!(gzip.record.body_sha256, gzip.record.fingerprint);
    assert!(
        gzip.document
            .as_ref()
            .unwrap()
            .starts_with(b"<!doctype html>")
    );
    let interrupted = &captures[1];
    assert_eq!(interrupted.record.flag.as_deref(), Some("network_error"));
    assert!(interrupted.record.body_sha256.is_none());
    assert!(interrupted.document.is_none());
    let binary = peer.stored("formats.test").pop().unwrap();
    assert_eq!(binary.record.flag.as_deref(), Some("not_text"));
    assert!(binary.record.body_sha256.is_none());
    assert!(binary.record.byte_length.is_none());
    assert!(binary.document.is_none());
}

#[tokio::test]
async fn invalid_gzip_leaves_a_failed_capture_and_the_next_text_can_still_be_read_offline() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    for path in ["size.test/gzip-reserved", "size.test/unknown-encoding"] {
        server.crawl(&mut peer, path, None, 1).await.unwrap();
    }
    let path = std::mem::replace(&mut peer.node.dir, tempfile::tempdir().unwrap());
    peer.task.abort();
    let _ = (&mut peer.task).await;
    drop(peer);
    let store = owc_store::Store::open(path.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 2);
    let captures = store
        .captures(&owc_store::Segment::from_key("size.test"))
        .unwrap();
    assert_eq!(captures[0].record.flag.as_deref(), Some("network_error"));
    assert!(captures[0].record.body_sha256.is_none());
    assert!(captures[0].document.is_none());
    assert_eq!(captures[1].record.flag, None);
    assert_eq!(captures[1].record.format.as_deref(), Some("html"));
    assert_eq!(captures[1].record.byte_length, Some(21));
    assert_eq!(
        captures[1].document.as_deref(),
        Some(b"<h2>Cancellation</h2>".as_slice())
    );
}

#[tokio::test]
async fn a_capture_says_how_long_its_whole_answer_took() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    server
        .crawl(
            &mut peer,
            "slow.test/trickle?bytes=5&interval=0.1",
            None,
            CEILING,
        )
        .await
        .unwrap();
    let captures = peer.stored("slow.test");
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].record.byte_length, Some(5));
    let millis = captures[0].record.response_time.unwrap();
    assert!((400..2_000).contains(&millis), "{millis}");
}

#[tokio::test]
async fn a_capture_with_no_answer_says_nothing_about_how_long_it_took() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    server
        .crawl(&mut peer, "slow.test/reset-at-once", None, CEILING)
        .await
        .unwrap();
    let captures = peer.stored("slow.test");
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].record.flag.as_deref(), Some("network_error"));
    assert_eq!(captures[0].record.response_time, None);
}

#[tokio::test]
async fn an_answer_too_large_after_its_status_keeps_its_response_time() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    server
        .crawl(&mut peer, "size.test/over-limit/stated", None, CEILING)
        .await
        .unwrap();
    let captures = peer.stored("size.test");
    assert_eq!(
        captures[0].record.flag.as_deref(),
        Some("document_too_large")
    );
    assert!(captures[0].record.response_time.is_some());
}

#[tokio::test]
async fn the_logs_give_both_the_status_and_the_problem_of_a_fetch() {
    let server = TestServer::start().await;

    let mut peer = Peer::new(&server).await;
    let data = peer.node.dir.path().to_owned();
    let logs = tracing::subscriber::set_default(owc_logs::subscriber(&data).unwrap());
    server
        .crawl(&mut peer, "size.test/over-limit/stated", None, CEILING)
        .await
        .unwrap();
    drop(logs);
    let fetch: Value = owc_logs::recent(&data, 250, tracing::Level::TRACE)
        .unwrap()
        .iter()
        .map(|entry| serde_json::from_str::<Value>(&entry.line).unwrap())
        .find(|line| line["message"] == "fetch")
        .unwrap();
    assert_eq!(fetch["status"], 200);
    assert_eq!(fetch["problem"], "document_too_large");
}

#[tokio::test]
async fn a_crawl_whose_saved_progress_is_full_ends_and_says_it_reached_its_limit() {
    let server = TestServer::start().await;
    let mut net = Network::new(None).unwrap();
    net.test_settings.checkpoint_bytes = (4 << 20).try_into().unwrap();
    let mut peer = Peer::on_network(net, server.fetcher()).await;
    let start = Some("size.test/links/count");
    let crawl = server.crawl(&mut peer, "size.test/*", start, CEILING);
    let report = timeout(Duration::from_secs(30), crawl)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((report.pages(), report.ending), (1, Ending::Capped));
    let service = &peer.node.service;
    let (site, name) = service.dispatch_keys().await.unwrap().remove(0);
    let saved = service.local_dispatch(&site, &name).await.unwrap().unwrap();
    assert!(saved.end.unwrap().capped && saved.checkpoint.pending.is_empty());
}

#[tokio::test]
async fn a_capture_flagged_by_its_headers_is_not_counted_as_a_page() {
    let server = TestServer::start().await;
    let mut peer = Peer::new(&server).await;
    let report = server
        .crawl(&mut peer, "status.test/challenge", None, 1)
        .await
        .unwrap();
    assert_eq!((report.pages(), report.flagged), (0, 1));
    assert_eq!(peer.stored("status.test")[0].record.flags(), ["blocked"]);
}

#[tokio::test]
async fn pages_with_real_content_are_told_from_those_without_and_the_flag_says_why() {
    let server = TestServer::start().await;
    let browsers = owc_browser::Browsers::new(std::path::Path::new("../../target"));
    assert!(browsers.installed(), "set OWC_BROWSER_HOME");
    let mut peer = Peer::with_fetcher(server.fetcher().with_browsers(browsers)).await;
    let data = peer.node.dir.path().to_owned();
    let logs = tracing::subscriber::set_default(owc_logs::subscriber(&data).unwrap());
    for path in [
        "stray-bytes",
        "stepping-stone",
        "heavy",
        "rendered-control-byte",
    ] {
        server
            .crawl(&mut peer, &format!("size.test/{path}"), None, 1)
            .await
            .unwrap();
    }
    drop(logs);

    let captures = peer.stored("size.test");
    let flags: Vec<_> = captures.iter().map(|c| c.record.flag.as_deref()).collect();
    assert_eq!(
        flags,
        [None, Some("empty_shell"), Some("transfer_limit"), None]
    );
    let heavy = String::from_utf8(captures[2].document.clone().unwrap()).unwrap();
    assert!(
        heavy.contains("These terms were shown before the video loaded."),
        "{heavy}"
    );

    let _rows = owc_store::RowsBuilder::start(data.clone(), peer.store.readers().clone(), |e| {
        panic!("{e}")
    });
    super::delivery::ready(&peer.node.service, 4).await.unwrap();
    let pages = super::delivery::query(
        &peer.node.service,
        &peer.store,
        "SELECT d.text LIKE '%written by a script%', d.text LIKE '%would expect Uber’s use of your data%' FROM pages p JOIN dom d USING (capture_id) WHERE d.name = 'p' ORDER BY p.url",
    )
    .await;
    assert_eq!(
        pages,
        [[true, false], [false, true]].map(|row| row.map(owc_sql::Value::Boolean))
    );

    let fetch: Value = owc_logs::recent(&data, 250, tracing::Level::TRACE)
        .unwrap()
        .iter()
        .map(|entry| serde_json::from_str::<Value>(&entry.line).unwrap())
        .find(|line| line["problem"] == "transfer_limit")
        .unwrap();
    assert!(fetch["loaded_bytes"].as_u64().unwrap() > 20 << 20);
    let largest = fetch["largest_downloads"].as_str().unwrap();
    assert_eq!(largest.matches("/heavy/video").count(), 5, "{largest}");
}
