use std::alloc::System;
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use owc_parse::{Format, ParseError, ParseLimits, ParseProgram, format};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use url::Url;

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const HUNGRY_BYTES: usize = 512 << 10;

fn short_time() -> ParseLimits {
    ParseLimits {
        time: Duration::from_secs(1),
        ..ParseLimits::default()
    }
}

fn small_memory() -> ParseLimits {
    ParseLimits {
        memory: 64 << 20,
        time: Duration::from_secs(5),
    }
}

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn program(limits: ParseLimits) -> ParseProgram {
    ParseProgram::new(env!("CARGO_BIN_EXE_owc-parse"), limits)
}

fn page() -> Url {
    Url::parse("http://example.com/").unwrap()
}

fn one_tag_with_attributes(count: usize) -> Vec<u8> {
    let attributes: String = (0..count).map(|index| format!(" a{index}")).collect();
    format!("<p{attributes}>").into_bytes()
}

fn values_in_one_array(bytes: usize) -> Vec<u8> {
    format!("[0{}]", ",0".repeat(bytes / 2)).into_bytes()
}

fn parsed_in_its_own_time(limits: ParseLimits, slow: Vec<u8>, allowed: Duration) {
    let program = program(limits);
    let (sender, slow_ended) = mpsc::channel();
    let started = Instant::now();
    let _slow = program.start(&slow, Format::Html, None, &page(), move |parsed| {
        let _ = sender.send((parsed, started.elapsed()));
    });
    for _ in 0..3 {
        let rows = program.parse(b"<a href=/next>next</a>", Format::Html, None, &page());
        assert_eq!(rows.unwrap().unwrap().links.len(), 1);
    }
    assert!(matches!(
        slow_ended.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    let (parsed, took) = slow_ended.recv().unwrap();
    assert_eq!(parsed.unwrap().err(), Some(ParseError::TimedOut));
    assert!(took >= limits.time && took < allowed, "{took:?}");
}

fn stopped_at_its_memory(limits: ParseLimits, hungry: Vec<u8>) {
    let program = program(limits);
    let region = Region::new(COUNTING);
    let parsed = program.parse(&hungry, Format::Json, None, &page()).unwrap();
    let allocated = region.change().bytes_allocated;
    assert_eq!(parsed.err(), Some(ParseError::MemoryExceeded));
    assert!(
        allocated < 2 * hungry.len() + (1 << 20),
        "{allocated} bytes for a document of {}",
        hungry.len()
    );
}

#[test]
fn a_parse_over_its_time_is_stopped_while_other_parses_go_on() {
    let _turn = one_at_a_time();
    parsed_in_its_own_time(
        short_time(),
        one_tag_with_attributes(400_000),
        Duration::from_secs(10),
    );
}

#[test]
fn a_parse_over_its_memory_is_stopped_and_the_memory_was_not_the_peers() {
    let _turn = one_at_a_time();
    stopped_at_its_memory(small_memory(), values_in_one_array(HUNGRY_BYTES));
}

#[test]
fn json_nested_100000_deep_is_proven_json_and_its_parse_ends_with_a_reason() {
    let _turn = one_at_a_time();
    let depth = 100_000;
    let document = format!("{}{}", "[".repeat(depth), "]".repeat(depth)).into_bytes();
    assert_eq!(format(&document, None, &page()), Format::Json);
    let limits = ParseLimits {
        memory: 16 << 20,
        time: Duration::from_millis(100),
    };
    let parsed = program(limits)
        .parse(&document, Format::Json, None, &page())
        .unwrap()
        .err();
    assert!(
        matches!(
            parsed,
            Some(ParseError::MemoryExceeded | ParseError::TimedOut)
        ),
        "{parsed:?}"
    );
}

#[test]
fn every_kind_of_document_comes_back_with_the_rows_it_gives_in_this_process() {
    let _turn = one_at_a_time();
    let program = program(ParseLimits::default());
    for (document, format) in [
        (
            &b"<html><script>{\"a\":[1]}</script><a href='x'>x</a>"[..],
            Format::Html,
        ),
        (
            b"<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'><script>[2]</script></html>",
            Format::Xml,
        ),
        (b"<a><b>", Format::Xml),
        (b"{\"a\":\"\\ud800\"}", Format::Json),
        (b"a,\"b\"\"c\"\n,d", Format::Csv),
        (b"a,b\"c\n", Format::Csv),
        (b"a\tb", Format::Tsv),
    ] {
        let content_type = Some("text/html; charset=windows-1252");
        assert_eq!(
            program.parse(document, format, content_type, &page()).unwrap(),
            owc_parse::parse(document, format, content_type, &page()),
            "{format:?}"
        );
    }
}

#[test]
#[ignore]
fn a_page_of_one_tag_with_1_8_million_attributes_is_stopped_soon_after_30_seconds() {
    let _turn = one_at_a_time();
    let page = one_tag_with_attributes(1_800_000);
    assert!(page.len() <= 24 << 20);
    parsed_in_its_own_time(ParseLimits::default(), page, Duration::from_secs(35));
}

#[test]
#[ignore]
fn a_document_built_to_need_more_than_a_gibibyte_is_stopped_at_its_memory() {
    let _turn = one_at_a_time();
    stopped_at_its_memory(ParseLimits::default(), values_in_one_array(8 << 20));
}
