use std::alloc::System;
use std::sync::{Mutex, MutexGuard};

use owc_parse::{Characters, LIMITS, Limits, dom};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const SMALL: Limits = Limits {
    rows: 16,
    text_bytes: 16,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: 16,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    json_rows: usize::MAX,
    json_text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
    csv_cells: usize::MAX,
};

fn characters(text: String) -> Characters {
    Characters {
        text,
        replaced: false,
        character_set: encoding_rs::UTF_8,
    }
}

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

fn one_element_with(attribute: impl Fn(usize) -> String) -> Characters {
    let attributes: String = (0..160_000).map(attribute).collect();
    characters(format!("<a{attributes}/>"))
}

#[test]
fn an_xml_element_over_the_limit_is_refused_before_its_attributes_are_kept() {
    let _turn = one_at_a_time();
    for document in [
        one_element_with(|index| format!(" a{index}='x'")),
        one_element_with(|index| format!(" xmlns:p{index}='u'")),
    ] {
        let used = allocated(|| assert!(dom::xml(&document, &SMALL).is_none()));
        assert!(used < 16 << 10, "{used}");
    }
}

#[test]
fn xml_text_over_the_limit_is_refused_before_it_is_kept() {
    let _turn = one_at_a_time();
    let document = characters(format!("<a>{}</a>", "x".repeat(1 << 20)));
    let limits = Limits {
        text_bytes: 2 << 20,
        ..NO_LIMITS
    };
    let used = allocated(|| assert!(dom::xml(&document, &limits).is_none()));
    assert!(used < 64 << 10, "{used}");
}

#[test]
fn html_attributes_over_the_limit_are_not_copied() {
    let _turn = one_at_a_time();
    let attributes: String = (0..40_000).map(|index| format!(" a{index}=x")).collect();
    let page = characters(format!("<p{attributes}>"));
    let used = allocated(|| assert!(dom::html(&page, &SMALL).is_none()));
    assert!(used < 4 << 20, "{used}");
}

#[test]
fn html_text_over_the_limit_is_not_kept() {
    let _turn = one_at_a_time();
    let page = characters(format!("<p>{}", "x".repeat(4 << 20)));
    let used = allocated(|| assert!(dom::html(&page, &SMALL).is_none()));
    assert!(used < 64 << 10, "{used}");
}

#[test]
fn namespaces_declared_once_cost_memory_in_line_with_the_document() {
    let _turn = one_at_a_time();
    let memory = |size: usize| {
        let declarations: String = (0..size)
            .map(|index| format!(" xmlns:p{index}='u'"))
            .collect();
        let document = characters(format!("<a{declarations}>{}</a>", "<b/>".repeat(size)));
        allocated(|| assert!(dom::xml(&document, &NO_LIMITS).is_some()))
    };
    let small = memory(2_000);
    let large = memory(16_000);
    assert!(large < small * 12, "{small} then {large}");
}

fn name(mut index: usize) -> String {
    let mut name = String::new();
    loop {
        name.push(char::from(b'a' + (index % 26) as u8));
        index /= 26;
        if index == 0 {
            return name;
        }
    }
}

#[test]
fn an_xml_element_of_a_million_attributes_is_refused_in_little_memory() {
    let _turn = one_at_a_time();
    let attributes: String = (0..1_000_000)
        .map(|index| format!(" {}=''", name(index)))
        .collect();
    let document = characters(format!("<a{attributes}/>"));
    assert!(document.text.len() <= 24 << 20);
    let used = allocated(|| assert!(dom::xml(&document, &LIMITS).is_none()));
    assert!(used < 8 << 20, "{used}");
}

#[test]
fn html_attributes_a_repeated_body_adds_over_the_limit_are_not_copied() {
    let _turn = one_at_a_time();
    let attributes: String = (0..40_000).map(|index| format!(" a{index}=x")).collect();
    let page = characters(format!("<p><body{attributes}>"));
    let limits = Limits {
        attributes_or_cells: 16,
        ..NO_LIMITS
    };
    let used = allocated(|| assert!(dom::html(&page, &limits).is_none()));
    assert!(used < 6 << 20, "{used}");
}
