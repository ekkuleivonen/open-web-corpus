use std::alloc::System;
use std::sync::{Mutex, MutexGuard};

use owc_parse::{CsvRow, LIMITS, Limits, csv_rows, tsv_rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Reader = fn(&str, &Limits) -> Option<Vec<CsvRow>>;

fn memory_to_refuse(reader: Reader, text: &str, text_bytes: usize) -> usize {
    let limits = Limits {
        rows: usize::MAX,
        text_bytes,
        json_rows: usize::MAX,
        json_text_bytes: usize::MAX,
        depth: 0,
        attributes_or_cells: usize::MAX,
        csv_cells: usize::MAX,
    };
    let region = Region::new(COUNTING);
    assert_eq!(reader(text, &limits), None);
    region.change().bytes_allocated
}

#[test]
fn what_is_allocated_stays_within_the_text_limit() {
    let _turn = one_at_a_time();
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

#[test]
fn a_cell_over_the_limit_is_not_read_before_the_record_is_refused() {
    let _turn = one_at_a_time();
    let long = "x".repeat(8_000_000);
    for (name, reader, text) in [
        (
            "plain",
            csv_rows as Reader,
            format!("{}{long}", ",".repeat(100_000)),
        ),
        (
            "quoted",
            csv_rows,
            format!("{}\"{long}\"", ",".repeat(100_000)),
        ),
        ("tabs", tsv_rows, format!("{}{long}", "\t".repeat(100_000))),
    ] {
        let region = Region::new(COUNTING);
        assert_eq!(reader(&text, &LIMITS), None, "{name}");
        let allocated = region.change().bytes_allocated;
        assert!(allocated < 4 << 20, "{name}: {allocated}");
    }
}

#[test]
fn a_record_of_ten_million_empty_cells_is_refused_in_little_memory() {
    let _turn = one_at_a_time();
    let text = ",".repeat(10_000_000);
    let region = Region::new(COUNTING);
    assert_eq!(csv_rows(&text, &LIMITS), None);
    let allocated = region.change().bytes_allocated;
    assert!(allocated < 4 << 20, "{allocated}");
}
