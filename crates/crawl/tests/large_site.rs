mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use common::{OnlyThis, TestLookup, TestServer, addresses, parse_program};
use owc_crawl::file::{CrawlFile, State};
use owc_crawl::{CEILING, CrawlRequest, Ending, Pattern, crawl};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::ParseLimits;
use owc_store::{Part, Store};

#[tokio::test]
#[ignore]
async fn a_crawl_of_the_hundred_thousand_page_host_captures_every_page_once() {
    let server = TestServer::start().await;
    let data = tempfile::tempdir().unwrap();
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
    let mut store = Store::open_with(data.path(), 4 * 1024 * 1024).unwrap();
    let request = CrawlRequest {
        pattern: Pattern::parse(&server.pattern("*.big.test/*")).unwrap(),
        from: None,
        limit: CEILING,
    };
    let started = Instant::now();
    let first_part = CrawlRequest {
        limit: 60_000,
        ..request.clone()
    };
    let stopped = crawl(
        &fetcher,
        &mut store,
        data.path(),
        &first_part,
        &parse_program(ParseLimits::default()),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(stopped.ending, Ending::Capped);
    let one_more = CrawlRequest {
        limit: first_part.limit + 1,
        ..request.clone()
    };
    carry_on_with_limit(data.path(), one_more.limit);
    let before = memory("VmRSS");
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let carry_on_started = Instant::now();
    let read_back = crawl(
        &fetcher,
        &mut store,
        data.path(),
        &one_more,
        &parse_program(ParseLimits::default()),
        |_| {},
    )
    .await
    .unwrap();
    let carry_on_took = carry_on_started.elapsed();
    let grew = memory("VmHWM").saturating_sub(before);
    assert!(read_back.carried_on);
    assert_eq!(read_back.captured, one_more.limit);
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
    carry_on_with_limit(data.path(), CEILING);
    let report = crawl(
        &fetcher,
        &mut store,
        data.path(),
        &request,
        &parse_program(ParseLimits::default()),
        |_| {},
    )
    .await
    .unwrap();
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
    let verified = store.verify().unwrap();
    assert_eq!(verified, urls.len() as u64);
    println!(
        "large site: {} pages captured once each, every fingerprint and signature checked, in {took:.0?}; carrying on after 60,000 pages ({document_bytes} bytes) took {carry_on_took:.1?} and grew memory by {grew} bytes",
        urls.len()
    );
}

fn carry_on_with_limit(data: &std::path::Path, limit: u64) {
    let mut file = CrawlFile::all(data).unwrap().pop().unwrap();
    file.state = State::Running;
    file.limit = limit;
    file.write(data).unwrap();
}

fn memory(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(field)).unwrap();
    let kilobytes: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kilobytes * 1024
}
