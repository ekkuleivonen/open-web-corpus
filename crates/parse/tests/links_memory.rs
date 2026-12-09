use std::alloc::System;

use owc_parse::{Characters, Limits, dom, links};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use url::Url;

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

fn memory_to_refuse(rows: usize, text_bytes: usize) -> usize {
    let page = Url::parse("http://example.com/").unwrap();
    let characters = Characters {
        text: format!(
            "{}{}",
            "<a href='/a'>link text</a>".repeat(100_000),
            "prose ".repeat(500_000)
        ),
        replaced: false,
        character_set: encoding_rs::UTF_8,
    };
    let tree = dom::html(&characters, &NO_LIMITS).unwrap();
    let limits = Limits {
        rows,
        text_bytes,
        json_rows: usize::MAX,
        json_text_bytes: usize::MAX,
        depth: usize::MAX,
        attributes_or_cells: usize::MAX,
        csv_cells: usize::MAX,
    };
    let region = Region::new(COUNTING);
    assert_eq!(links(&tree, &page, &limits), None);
    region.change().bytes_allocated
}

#[test]
fn a_page_over_a_limit_is_refused_before_its_links_are_gathered() {
    let over_the_rows = memory_to_refuse(10, usize::MAX);
    assert!(over_the_rows < 64 << 10, "{over_the_rows}");
    let over_the_text = memory_to_refuse(usize::MAX, 1_000);
    assert!(over_the_text < 64 << 10, "{over_the_text}");
}
