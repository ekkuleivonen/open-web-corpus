mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use common::{OnlyThis, TestLookup, TestServer, addresses, parse_program};
use owc_crawl::{CEILING, CrawlOutcome, CrawlRequest, CrawlStore, Ending, Pattern, crawl_shared};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::ParseLimits;
use owc_store::{Part, Store};

#[tokio::test]
#[ignore]
async fn a_crawl_of_the_hundred_thousand_page_host_captures_every_page_once() {
    let server = TestServer::start().await;
    let data = common::test_peer::folder().unwrap();
    let fetcher = Fetcher::with(
        TestLookup::new(),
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

    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("*.big.test/*")).unwrap(),
        from: None,
        limit: CEILING,
    };
    let started = Instant::now();
    let run = async |stop_after: usize| {
        let store = CrawlStore::new(
            Store::open(data.path()).unwrap(),
            parse_program(ParseLimits::default()),
            owc_store::Readers::new(),
        );
        let (cancel, active) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
        let mut seen = 0;
        let result = crawl_shared(
            &fetcher,
            &store,
            data.path(),
            &request,
            active,
            &owc_logs::Logs::default(),
            |_| {
                seen += 1;
                if seen == stop_after {
                    cancel.send(owc_crawl::Signal::Shutdown).unwrap();
                }
            },
        )
        .await
        .unwrap();
        (result, seen)
    };
    assert_eq!(run(60_000).await, (CrawlOutcome::Cancelled, 60_000));
    let before = memory("VmRSS");
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let carry_on_started = Instant::now();
    assert_eq!(run(1).await, (CrawlOutcome::Cancelled, 1));
    let carry_on_took = carry_on_started.elapsed();
    let grew = memory("VmHWM").saturating_sub(before);
    let store = Store::open(data.path()).unwrap();
    let document_bytes: u64 = store
        .records(&Part::whole_site("big.test"))
        .unwrap()
        .iter()
        .filter_map(|stored| stored.record.byte_length)
        .sum();
    assert!(
        grew < document_bytes / 2,
        "carrying on grew memory by {grew} bytes, with {document_bytes} bytes of pages stored"
    );
    drop(store);
    let (CrawlOutcome::Finished(report), last) = run(usize::MAX).await else {
        panic!("cancelled")
    };
    assert_eq!(report.captured, 60_001 + last as u64);
    let store = Store::open(data.path()).unwrap();
    let took = started.elapsed();
    assert!(report.carried_on);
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
    assert!(captures.iter().all(|stored| stored.record.flag.is_none()));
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
    let index = owc_crawl::index::Index::read(data.path()).unwrap().unwrap();
    let readers = owc_store::Readers::new();
    let parts = owc_store::snapshot(data.path()).unwrap();
    let check = |deadline| {
        index
            .local_coverage(data.path(), &parts, &readers, 1 << 20, deadline)
            .unwrap()
    };
    let cold = Instant::now();
    let covered = check(cold + Duration::from_secs(120));
    let warm = Instant::now();
    assert_eq!(check(cold), covered);
    println!(
        "100,000 captures: local coverage {:?} cold, {:?} unchanged",
        warm - cold,
        warm.elapsed()
    );
    let verified = store.verify().unwrap();
    assert_eq!(verified, urls.len() as u64);
    println!(
        "large site: {} pages captured once each, every fingerprint and signature checked, in {took:.0?}; carrying on after 60,000 pages ({document_bytes} bytes) took {carry_on_took:.1?} and grew memory by {grew} bytes",
        urls.len()
    );
}

fn memory(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(field)).unwrap();
    let kilobytes: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kilobytes * 1024
}
