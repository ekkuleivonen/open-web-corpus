use std::alloc::System;

use owc_parse::{CsvRow, Limits, csv_rows, tsv_rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

type Reader = fn(&str, &Limits) -> Option<Vec<CsvRow>>;

fn memory_to_refuse(reader: Reader, text: &str, text_bytes: usize) -> usize {
    let limits = Limits {
        rows: usize::MAX,
        text_bytes,
        depth: 0,
    };
    let region = Region::new(COUNTING);
    assert_eq!(reader(text, &limits), None);
    region.change().bytes_allocated
}

#[test]
fn what_is_allocated_stays_within_the_text_limit() {
    let long = "x".repeat(1 << 20);
    for (name, reader, text) in [
        ("commas", csv_rows as Reader, ",".repeat(100_000)),
        ("tabs", tsv_rows, "\t".repeat(100_000)),
        ("plain cell", csv_rows, long.clone()),
        ("quoted cell", csv_rows, format!("\"{long}\"")),
    ] {
        let allocated = memory_to_refuse(reader, &text, 16);
        assert!(allocated < 4 << 10, "{name}: {allocated}");
    }
}
