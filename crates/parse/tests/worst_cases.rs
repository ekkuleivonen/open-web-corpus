use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use owc_parse::{
    Characters, JsonOutcome, LIMITS, ScriptJsonOutcome, csv_rows, dom, json_rows, links,
    script_json_rows,
};
use peak_alloc::PeakAlloc;
use url::Url;

#[global_allocator]
static COUNTING: PeakAlloc = PeakAlloc;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const LARGEST_DOCUMENT: usize = 10 << 20;
const MIB: usize = 1 << 20;

struct Case {
    name: &'static str,
    document: String,
    read: fn(String),
    most_memory: usize,
}

fn characters(text: String) -> Characters {
    Characters {
        text,
        replaced: false,
        character_set: encoding_rs::UTF_8,
    }
}

fn whole_page(text: String) {
    let tree = dom::html(&characters(text), &LIMITS).unwrap();
    let page = Url::parse("http://example.com/").unwrap();
    let links = links(&tree, &page, &LIMITS);
    let json = script_json_rows(&tree, &LIMITS);
    assert!(links.is_some() && matches!(json, ScriptJsonOutcome::Rows(_)));
}

fn xml_tree(text: String) {
    assert!(dom::xml(&characters(text), &LIMITS).is_some());
}

fn json(text: String) {
    assert!(matches!(json_rows(&text, 0, &LIMITS), JsonOutcome::Rows(_)));
}

fn csv(text: String) {
    assert!(csv_rows(&text, &LIMITS).is_some());
}

fn cases() -> Vec<Case> {
    let elements = LIMITS.rows - 10;
    vec![
        Case {
            name: "elements with as many attributes as fit",
            document: "<p a b c d><p a b c>".repeat(elements / 2),
            read: whole_page,
            most_memory: 1_000 * MIB,
        },
        Case {
            name: "links",
            document: "<a href=x>".repeat(elements),
            read: whole_page,
            most_memory: 800 * MIB,
        },
        Case {
            name: "a script of JSON",
            document: format!("<script>[0{}]</script>", ",0".repeat(elements)),
            read: whole_page,
            most_memory: 500 * MIB,
        },
        Case {
            name: "XML elements",
            document: format!("<r>{}</r>", "<a/>".repeat(elements)),
            read: xml_tree,
            most_memory: 560 * MIB,
        },
        Case {
            name: "the attributes of one XML element",
            document: format!(
                "<r{}/>",
                (0..960_000)
                    .map(|index| format!(" a{index}=''"))
                    .collect::<String>()
            ),
            read: xml_tree,
            most_memory: 250 * MIB,
        },
        Case {
            name: "JSON nested as deep as the text allows",
            document: format!(
                "{}0{}]{}",
                "[".repeat(13),
                ",0".repeat(LIMITS.rows - 14),
                "]".repeat(12)
            ),
            read: json,
            most_memory: 480 * MIB,
        },
        Case {
            name: "CSV records of empty cells",
            document: format!("{}\n", ",".repeat(33)).repeat(300_000),
            read: csv,
            most_memory: 580 * MIB,
        },
    ]
}

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
#[ignore]
fn the_worst_documents_we_could_build_stay_within_their_memory() {
    let _turn = one_at_a_time();
    for case in cases() {
        assert!(case.document.len() <= LARGEST_DOCUMENT, "{}", case.name);
        COUNTING.reset_peak_usage();
        let before = COUNTING.current_usage();
        (case.read)(case.document);
        let allocated = COUNTING.peak_usage() - before;
        assert!(
            allocated < case.most_memory,
            "{}: {} MiB",
            case.name,
            allocated / MIB
        );
    }
}

#[test]
#[ignore]
fn the_worst_documents_we_could_build_are_read_within_five_seconds() {
    let _turn = one_at_a_time();
    for case in cases() {
        let started = Instant::now();
        (case.read)(case.document);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "{}: {took:?}", case.name);
    }
}
