#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::collections::BTreeMap;
use std::path::Path;

use owc_parse::{CsvRow, Format, Limits, characters, csv_rows, format, tsv_rows};
use saved_responses::{Saved, saved_responses};
use url::Url;

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    depth: usize::MAX,
};

const RECORDS_COUNTED_BY_HAND: [(&str, usize); 8] = [
    ("r025", 504),
    ("r041", 25),
    ("r058", 948),
    ("r089", 21566),
    ("r101", 825),
    ("r102", 250),
    ("r167", 6),
    ("r187", 1834),
];

fn text_of(saved: &Saved) -> String {
    characters(&saved.body, Format::Csv, saved.content_type.as_deref()).text
}

fn read_as_csv() -> Vec<&'static Saved> {
    saved_responses()
        .iter()
        .filter(|saved| saved.is_text())
        .filter(|saved| {
            let address = Url::parse(&saved.url).unwrap();
            format(&saved.body, saved.declared.as_deref(), &address) == Format::Csv
        })
        .collect()
}

fn saved(id: &str) -> &'static Saved {
    saved_responses()
        .iter()
        .find(|saved| saved.id == id)
        .unwrap()
}

#[test]
fn the_saved_csv_responses_give_the_records_counted_by_hand() {
    let counted: BTreeMap<&str, usize> = read_as_csv()
        .iter()
        .map(|saved| {
            let rows = csv_rows(&text_of(saved), &NO_LIMITS);
            (saved.id.as_str(), rows.map_or(0, |rows| rows.len()))
        })
        .collect();
    assert_eq!(counted, BTreeMap::from(RECORDS_COUNTED_BY_HAND));
}

#[test]
fn every_raw_read_as_one_record_gives_back_its_cells() {
    for saved in read_as_csv() {
        for row in csv_rows(&text_of(saved), &NO_LIMITS).unwrap() {
            let again = csv_rows(&format!("{}\n", row.raw), &NO_LIMITS).unwrap();
            assert_eq!(again.len(), 1, "{} row {}", saved.id, row.row_index);
            assert_eq!(
                again[0].cells, row.cells,
                "{} row {}",
                saved.id, row.row_index
            );
        }
    }
}

#[test]
fn a_saved_csv_response_over_a_limit_loses_all_its_rows() {
    let text = text_of(saved("r058"));
    let rows = |limits: Limits| csv_rows(&text, &limits).map(|rows| rows.len());
    assert_eq!(
        rows(Limits {
            rows: 948,
            ..NO_LIMITS
        }),
        Some(948)
    );
    assert_eq!(
        rows(Limits {
            rows: 947,
            ..NO_LIMITS
        }),
        None
    );
    assert_eq!(
        rows(Limits {
            text_bytes: 25638,
            ..NO_LIMITS
        }),
        Some(948)
    );
    assert_eq!(
        rows(Limits {
            text_bytes: 25637,
            ..NO_LIMITS
        }),
        None
    );
}

#[test]
fn the_test_servers_tsv_file_gives_its_rows() {
    let document = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testserver/fixtures/data.tsv"),
    )
    .unwrap();
    let text = characters(&document, Format::Tsv, Some("text/tab-separated-values")).text;
    let row = |row_index: usize, raw: &str| CsvRow {
        row_index,
        cells: raw.split('\t').map(str::to_owned).collect(),
        raw: raw.to_owned(),
    };
    assert_eq!(
        tsv_rows(&text, &NO_LIMITS),
        Some(vec![
            row(0, "id\tname\tplatforms\topen"),
            row(1, "1\tHarbour\t4\ttrue"),
            row(2, "2\tOrchard\t2\tfalse"),
            row(3, "3\tCafé Square\t1\ttrue"),
        ])
    );
}
