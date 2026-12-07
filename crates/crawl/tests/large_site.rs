mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use common::{OnlyThis, TestLookup, TestServer, addresses};
use owc_crawl::{CEILING, CrawlRequest, Ending, Pattern, crawl};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_store::{Part, Store};

#[tokio::test]
#[ignore]
async fn a_crawl_of_the_hundred_thousand_page_host_captures_every_page_once() {
    let server = TestServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let fetcher = Fetcher::with(
        TestLookup,
        OnlyThis(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            server.main,
        )),
        Limits::default(),
        Pace {
            interval: Duration::from_micros(2_500),
            longest_wait: Duration::from_secs(5),
        },
    );
    let mut store = Store::open(data.path()).unwrap();
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("*.big.test/*")).unwrap(),
        from: None,
        limit: CEILING,
    };
    let started = Instant::now();
    let report = crawl(&fetcher, &mut store, data.path(), &request, |_| {})
        .await
        .unwrap();
    let took = started.elapsed();
    assert_eq!(report.ending, Ending::Finished);
    let expected = server.expected("*.big.test/*", None).await;
    let captures = store.captures(&Part::whole_site("big.test")).unwrap();
    let urls: Vec<&str> = captures
        .iter()
        .map(|stored| stored.record.url.as_str())
        .collect();
    let unique: BTreeSet<String> = urls.iter().map(|url| (*url).to_owned()).collect();
    assert_eq!(unique.len(), urls.len(), "a page was captured twice");
    assert_eq!(unique, addresses(&expected));
    assert!(captures.iter().all(|stored| stored.record.error.is_none()));
    let fingerprints: BTreeMap<&str, &str> = expected["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["sha256"].as_array().unwrap())
        .map(|(address, sha)| (address.as_str().unwrap(), sha.as_str().unwrap()))
        .collect();
    for capture in &captures {
        let held: String = capture
            .record
            .fingerprint
            .as_ref()
            .unwrap()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            held,
            fingerprints[capture.record.url.as_str()],
            "{}",
            capture.record.url
        );
    }
    let verified = store.verify().unwrap();
    assert_eq!(verified, urls.len() as u64);
    println!(
        "large site: {} pages captured once each, every fingerprint and signature checked, in {took:.0?}",
        urls.len()
    );
}
