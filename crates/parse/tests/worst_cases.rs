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

const LARGEST_DOCUMENT: usize = 24 << 20;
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

fn xml_refused(text: String) {
    assert!(dom::xml(&characters(text), &LIMITS).is_none());
}

fn csv_refused(text: String) {
    assert!(csv_rows(&text, &LIMITS).is_none());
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

fn attributes(count: usize, value: &str) -> String {
    (0..count)
        .map(|index| format!(" {}{value}", name(index)))
        .collect()
}

fn json_nested(depth: usize) -> String {
    format!(
        "{}0{}{}",
        "[".repeat(depth),
        ",0".repeat(LIMITS.json_rows - depth - 1),
        "]".repeat(depth)
    )
}

fn csv_records(cells: usize, cell: &str) -> String {
    let record = format!("{}\n", vec![cell; cells].join(","));
    let records = (LIMITS.csv_cells / cells)
        .min(LIMITS.rows)
        .min(LARGEST_DOCUMENT / record.len());
    record.repeat(records)
}

const ELEMENTS: &str = "<p a b c d e f g h i j><p a b c d e f g h i j k>";

fn cases() -> Vec<Case> {
    let elements = LIMITS.rows - 10;
    let deepest_divs = LIMITS.depth - 3;
    let nested_divs = format!(
        "{}x{}",
        "<div>".repeat(deepest_divs),
        "</div>".repeat(deepest_divs)
    );
    vec![
        Case {
            name: "elements with as many attributes as fit",
            document: ELEMENTS.repeat(elements / 2),
            read: whole_page,
            most_memory: 1_700 * MIB,
        },
        Case {
            name: "a script of JSON beside elements with attributes",
            document: {
                let script = format!("<script>{}</script>", json_nested(13));
                let pairs = (LARGEST_DOCUMENT - script.len()) / ELEMENTS.len();
                format!("{script}{}", ELEMENTS.repeat(pairs))
            },
            read: whole_page,
            most_memory: 2_000 * MIB,
        },
        Case {
            name: "links",
            document: "<a href=xxxxxxxxxxxxxx>".repeat(elements),
            read: whole_page,
            most_memory: 750 * MIB,
        },
        Case {
            name: "divs nested as deep as allowed",
            document: nested_divs.repeat(LIMITS.rows / (deepest_divs + 1) - 1),
            read: whole_page,
            most_memory: 600 * MIB,
        },
        Case {
            name: "a script of JSON nested as deep as the text allows",
            document: format!("<script>{}</script>", json_nested(13)),
            read: whole_page,
            most_memory: 1_300 * MIB,
        },
        Case {
            name: "XML elements",
            document: format!("<r>{}</r>", "<aaaaaaaaaaaaaaaaaaaa/>".repeat(elements)),
            read: xml_tree,
            most_memory: 540 * MIB,
        },
        Case {
            name: "one HTML tag with as many attributes as are allowed",
            document: format!("<p{}>", attributes(LIMITS.attributes_or_cells, "")),
            read: whole_page,
            most_memory: 32 * MIB,
        },
        Case {
            name: "one XML element with as many attributes as are allowed",
            document: format!("<r{}/>", attributes(LIMITS.attributes_or_cells, "=''")),
            read: xml_tree,
            most_memory: 32 * MIB,
        },
        Case {
            name: "one XML element with a million attributes",
            document: format!("<r{}/>", attributes(1_000_000, "=''")),
            read: xml_refused,
            most_memory: 16 * MIB,
        },
        Case {
            name: "JSON nested as deep as the text allows",
            document: json_nested(13),
            read: json,
            most_memory: 850 * MIB,
        },
        Case {
            name: "JSON under a name as long as the text allows",
            document: format!(
                "{{\"{}\":[0{}]}}",
                "n".repeat(57),
                ",0".repeat(LIMITS.json_rows - 3)
            ),
            read: json,
            most_memory: 580 * MIB,
        },
        Case {
            name: "one CSV record of empty cells",
            document: ",".repeat(LARGEST_DOCUMENT),
            read: csv_refused,
            most_memory: 8 * MIB,
        },
        Case {
            name: "CSV records of empty cells, more than are allowed",
            document: format!("{}\n", ",".repeat(32)).repeat(LARGEST_DOCUMENT / 33),
            read: csv_refused,
            most_memory: 400 * MIB,
        },
        Case {
            name: "CSV records of empty cells, as many as are allowed",
            document: csv_records(17, ""),
            read: csv,
            most_memory: 330 * MIB,
        },
        Case {
            name: "CSV records of short cells, as many as are allowed",
            document: csv_records(9, "xx"),
            read: csv,
            most_memory: 370 * MIB,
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
