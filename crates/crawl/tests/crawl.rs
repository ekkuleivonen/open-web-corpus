mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{Peer, TestServer, addresses, parse_program};
use owc_crawl::{CEILING, CrawlRequest, CrawlStore, Ending, Pattern, crawl_shared};
use owc_logs::Logs;
use owc_parse::ParseLimits;
use serde_json::Value;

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
async fn a_whole_site_is_captured_exactly_as_the_test_server_expects() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let report = server
        .crawl(&mut peer, "*.small.co.uk/*", None, CEILING)
        .await
        .unwrap();
    let expected = server.expected("*.small.co.uk/*", None).await;
    let captures = peer.stored("small.co.uk");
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
    let mut peer = Peer::new();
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
async fn a_start_outside_the_pattern_is_read_for_links_and_not_kept() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = "news.small.co.uk/";
    server
        .crawl(&mut peer, "news.small.co.uk/item*", Some(from), CEILING)
        .await
        .unwrap();
    let expected = server.expected("news.small.co.uk/item*", Some(from)).await;
    let captures = peer.stored("small.co.uk");
    assert_eq!(unflagged(&captures), addresses(&expected));
    assert_eq!(captures.len(), addresses(&expected).len());
    assert!(!unflagged(&captures).contains(&server.url(from).to_string()));
}

#[tokio::test]
async fn a_missing_start_falls_back_to_the_front_page_and_is_kept_as_a_failed_capture() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    server
        .crawl(&mut peer, "news.small.co.uk/story/*", None, CEILING)
        .await
        .unwrap();
    let expected = server.expected("news.small.co.uk/story/*", None).await;
    assert_eq!(expected["front_page_fallback"], true);
    let captures = peer.stored("small.co.uk");
    assert_eq!(unflagged(&captures), addresses(&expected));
    let flagged: Vec<&str> = captures
        .iter()
        .filter(|stored| stored.record.flag.is_some())
        .map(|stored| stored.record.url.as_str())
        .collect();
    assert_eq!(flagged, [server.url("news.small.co.uk/story/").as_str()]);
}

#[tokio::test]
async fn a_missing_single_address_is_one_failed_capture_and_nothing_else() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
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
    let mut peer = Peer::new();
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
    let mut peer = Peer::new();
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
async fn repairing_a_local_write_error_keeps_the_earlier_captures() -> anyhow::Result<()> {
    let server = TestServer::start().await;
    let Peer { data, mut store } = Peer::new();
    let parts = data.path().join("parts");
    let moved = data.path().join("unavailable");
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("feeds.test/*"))?,
        from: None,
        limit: 3,
    };
    let program = parse_program(ParseLimits::default());
    let mut id = None;
    let error = owc_crawl::crawl(
        &server.fetcher(),
        &mut store,
        data.path(),
        &request,
        &program,
        |v| {
            if id.is_none() {
                id = Some(v.crawl.clone());
                std::fs::rename(&parts, &moved).unwrap();
            }
        },
    )
    .await
    .unwrap_err();
    drop(store);
    std::fs::rename(&moved, &parts)?;
    assert!(error.to_string().contains("archive failed"), "{error}");
    let mut store = owc_store::Store::open(data.path())?;
    let resumed = owc_crawl::crawl(
        &server.fetcher(),
        &mut store,
        data.path(),
        &request,
        &program,
        |v| {
            assert_ne!(v.address.path(), "/");
        },
    )
    .await?;
    assert!(resumed.carried_on);
    assert_eq!(Some(resumed.crawl), id);
    assert_eq!((resumed.captured, store.verify()?), (3, 3));
    Ok(())
}

fn reopen_with_limit(data: &std::path::Path, limit: u64) {
    let mut file = owc_crawl::file::CrawlFile::all(data)
        .unwrap()
        .pop()
        .unwrap();
    file.state = owc_crawl::file::State::Running;
    file.limit = limit;
    std::fs::remove_file(data.join(owc_crawl::index::DATABASE)).unwrap();
    file.write(data).unwrap();
}

#[tokio::test]
async fn carrying_on_counts_what_was_already_captured_toward_the_limit() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = Some("news.small.co.uk/");
    let first = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, 5)
        .await
        .unwrap();
    assert_eq!((first.ending, first.captured), (Ending::Capped, 5));
    reopen_with_limit(peer.data.path(), 12);
    let second = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, 12)
        .await
        .unwrap();
    assert!(second.carried_on);
    assert_eq!((second.ending, second.captured), (Ending::Capped, 12));
    assert_eq!(peer.stored("small.co.uk").len(), 12);
}

#[tokio::test]
async fn carrying_on_reads_a_start_outside_the_pattern_again() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = Some("news.small.co.uk/");
    server
        .crawl(&mut peer, "news.small.co.uk/item*", from, 1)
        .await
        .unwrap();
    reopen_with_limit(peer.data.path(), CEILING);
    server
        .crawl(&mut peer, "news.small.co.uk/item*", from, CEILING)
        .await
        .unwrap();
    let expected = server.expected("news.small.co.uk/item*", from).await;
    let captures = peer.stored("small.co.uk");
    assert_eq!(unflagged(&captures), addresses(&expected));
    assert_eq!(captures.len(), addresses(&expected).len());
    let start_reads = requested(&server.log().await)
        .iter()
        .filter(|request| **request == format!("news.small.co.uk:{}/", server.main))
        .count();
    assert_eq!(start_reads, 2);
}

#[tokio::test]
async fn carrying_on_a_crawl_that_kept_everything_up_to_its_limit_reports_finished() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = Some("news.small.co.uk/");
    let pages = addresses(&server.expected("news.small.co.uk/item*", from).await).len() as u64;
    let first = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, pages)
        .await
        .unwrap();
    assert_eq!((first.ending, first.captured), (Ending::Finished, pages));
    reopen_with_limit(peer.data.path(), pages);
    let second = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, pages)
        .await
        .unwrap();
    assert!(second.carried_on);
    assert_eq!((second.ending, second.captured), (Ending::Finished, pages));
    assert_eq!(peer.stored("small.co.uk").len() as u64, pages);
}

#[tokio::test]
async fn carrying_on_after_a_failed_start_falls_back_to_the_front_page_again() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    server
        .crawl(&mut peer, "news.small.co.uk/story/*", None, 1)
        .await
        .unwrap();
    reopen_with_limit(peer.data.path(), CEILING);
    server
        .crawl(&mut peer, "news.small.co.uk/story/*", None, CEILING)
        .await
        .unwrap();
    let expected = server.expected("news.small.co.uk/story/*", None).await;
    let captures = peer.stored("small.co.uk");
    assert_eq!(unflagged(&captures), addresses(&expected));
    assert_eq!(captures.len(), addresses(&expected).len() + 1);
}

#[tokio::test]
async fn captures_go_to_the_patterns_site_whatever_the_start() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    server
        .crawl(
            &mut peer,
            "other.test/*",
            Some("status.test/redirect/other-site"),
            CEILING,
        )
        .await
        .unwrap();
    assert_eq!(
        peer.store.parts(),
        [owc_store::Part::whole_site("other.test")]
    );
}

#[tokio::test]
async fn crawling_a_pattern_again_after_it_finished_is_a_new_crawl_that_fetches_everything_again() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = Some("news.small.co.uk/");
    let first = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, CEILING)
        .await
        .unwrap();
    let second = server
        .crawl(&mut peer, "news.small.co.uk/item*", from, CEILING)
        .await
        .unwrap();
    assert!(!second.carried_on);
    assert_ne!(first.crawl, second.crawl);
    assert_eq!(first.captured, second.captured);
    let captures = peer.stored("small.co.uk");
    for crawl in [&first.crawl, &second.crawl] {
        let urls: BTreeSet<&str> = captures
            .iter()
            .filter(|stored| &stored.record.crawl == crawl)
            .map(|stored| stored.record.url.as_str())
            .collect();
        assert_eq!(urls.len() as u64, first.captured);
    }
}

#[tokio::test]
async fn the_archive_distinguishes_gzip_and_binary_responses_from_an_interrupted_capture() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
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
    assert!(binary.record.body_sha256.is_some());
    assert!(binary.document.is_none());
}

#[tokio::test]
async fn invalid_gzip_leaves_a_failed_capture_and_the_next_text_can_still_be_read_offline() {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    for path in ["size.test/gzip-reserved", "size.test/unknown-encoding"] {
        server.crawl(&mut peer, path, None, 1).await.unwrap();
    }
    drop(peer.store);
    let store = owc_store::Store::open(peer.data.path()).unwrap();
    assert_eq!(store.verify().unwrap(), 2);
    let captures = store
        .captures(&owc_store::Part::whole_site("size.test"))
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
    let mut peer = Peer::new();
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
    let mut peer = Peer::new();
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
    let mut peer = Peer::new();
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
    let Peer { data, store } = Peer::new();
    let store = CrawlStore::new(
        store,
        parse_program(ParseLimits::default()),
        owc_store::Readers::new(),
    );
    let logs = Logs::open(data.path());
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("size.test/over-limit/stated")).unwrap(),
        from: None,
        limit: CEILING,
    };
    let (_cancel, cancelled) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
    crawl_shared(
        &server.fetcher(),
        &store,
        data.path(),
        &request,
        cancelled,
        &logs,
        |_| {},
    )
    .await
    .unwrap();
    logs.close();
    let fetch: Value = owc_logs::recent(data.path(), 250)
        .unwrap()
        .iter()
        .map(|entry| serde_json::from_str::<Value>(&entry.line).unwrap())
        .find(|line| line["what"] == "fetch")
        .unwrap();
    assert_eq!(fetch["status"], 200);
    assert_eq!(fetch["problem"], "document_too_large");
}

#[tokio::test]
async fn resuming_a_redirect_across_sites_finds_both_captures() -> anyhow::Result<()> {
    let server = TestServer::start().await;
    let mut peer = Peer::new();
    let from = Some("status.test/redirect/other-site");
    let first = server.crawl(&mut peer, "*.test/*", from, 2).await?;
    assert_eq!(first.captured, 2);
    for site in ["status.test", "other.test"] {
        assert_eq!(peer.stored(site)[0].sequence, 1);
    }
    reopen_with_limit(peer.data.path(), 3);
    let resumed = server.crawl(&mut peer, "*.test/*", from, 3).await?;
    assert!(resumed.carried_on);
    assert_eq!(resumed.captured, 2);
    assert_eq!(requested(&server.log().await).len(), 2);
    Ok(())
}
