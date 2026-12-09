use std::alloc::System;

use owc_parse::{JsonOutcome, Limits, json_rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

fn memory_to_refuse(text: &str, text_bytes: usize) -> usize {
    let limits = Limits {
        rows: 0,
        text_bytes: 0,
        json_rows: usize::MAX,
        json_text_bytes: text_bytes,
        depth: 0,
        attributes_or_cells: usize::MAX,
        csv_cells: usize::MAX,
    };
    let region = Region::new(COUNTING);
    assert_eq!(json_rows(text, 0, &limits), JsonOutcome::OverLimit);
    region.change().bytes_allocated
}

#[test]
fn what_is_allocated_stays_within_the_text_limit() {
    let long_string = format!("[\"{}\"]", "x".repeat(1 << 20));
    let allocated = memory_to_refuse(&long_string, 16);
    assert!(allocated < 4 << 10, "{allocated}");
    for size in [8_000, 16_000] {
        let long_path = format!("{{\"{}\":[0{}]}}", "n".repeat(size), ",0".repeat(size - 1));
        let allocated = memory_to_refuse(&long_path, 64 << 10);
        assert!(allocated < 1 << 20, "{size}: {allocated}");
    }
}
