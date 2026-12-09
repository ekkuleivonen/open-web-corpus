use std::alloc::System;

use owc_parse::{Characters, Dom, Limits, ScriptJsonOutcome, dom, script_json_rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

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

fn page_of_scripts(script: &str, count: usize) -> Dom {
    let characters = Characters {
        text: format!("<script>{script}</script>").repeat(count),
        replaced: false,
        character_set: encoding_rs::UTF_8,
    };
    dom::html(&characters, &NO_LIMITS).unwrap()
}

#[test]
fn a_page_over_a_limit_is_refused_without_building_the_rows_of_every_script() {
    let many_values = format!("[0{}]", ",0".repeat(499));
    let long_string = format!("[\"{}\"]", "x".repeat(16 << 10));
    for (page, limits) in [
        (
            page_of_scripts(&many_values, 2_000),
            Limits {
                json_rows: 2_000,
                ..NO_LIMITS
            },
        ),
        (
            page_of_scripts(&long_string, 2_000),
            Limits {
                json_text_bytes: 256 << 10,
                ..NO_LIMITS
            },
        ),
    ] {
        let region = Region::new(COUNTING);
        assert_eq!(
            script_json_rows(&page, &limits),
            ScriptJsonOutcome::OverLimit
        );
        let allocated = region.change().bytes_allocated;
        assert!(allocated < 2 << 20, "{allocated}");
    }
}
