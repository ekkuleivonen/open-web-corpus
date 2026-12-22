use std::alloc::System;
use std::sync::{Mutex, MutexGuard};

use owc_parse::{Format, ParseLimits, parse_with_limits};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use url::Url;

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn allocated(read: impl FnOnce()) -> usize {
    let region = Region::new(COUNTING);
    read();
    region.change().bytes_allocated
}

#[test]
fn namespaces_declared_once_cost_memory_in_line_with_the_document() {
    let _turn = one_at_a_time();
    let page = Url::parse("http://example.com/").unwrap();
    let limits = ParseLimits {
        element_attributes: 20_000,
        ..ParseLimits::default()
    };
    let memory = |size: usize| {
        let declarations: String = (0..size)
            .map(|index| format!(" xmlns:p{index}='u'"))
            .collect();
        let document = format!("<a{declarations}>{}</a>", "<b/>".repeat(size));
        allocated(|| {
            assert!(
                parse_with_limits(document.as_bytes(), Format::Xml, None, &page, limits).is_ok()
            )
        })
    };
    let small = memory(2_000);
    let large = memory(16_000);
    assert!(large < small * 12, "{small} then {large}");
}
