#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use owc_flagger::{FLAGGER_VERSION, RULES, flagger_flags};
use owc_store::{CaptureRecord, header};
use saved_responses::{Saved, saved_responses};

const WRITE_AGAIN: &str = "OWC_WRITE_FLAGS";

fn kept_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("flags.txt")
}

fn record_of(saved: &Saved) -> CaptureRecord {
    let mut record = CaptureRecord::new(&saved.url, 0, "saved");
    record.http_status = saved.status;
    record.response_headers = saved
        .response_headers
        .iter()
        .map(|(name, value)| header(name.as_bytes(), value.as_bytes()))
        .collect();
    record
}

fn flags_now() -> BTreeMap<String, String> {
    saved_responses()
        .iter()
        .map(|saved| {
            let flags: Vec<&str> = flagger_flags(&record_of(saved))
                .into_iter()
                .map(|flag| flag.as_str())
                .collect();
            let flags = if flags.is_empty() {
                "-".to_owned()
            } else {
                flags.join(" ")
            };
            (saved.id.clone(), flags)
        })
        .collect()
}

fn read_kept() -> (u32, BTreeMap<String, String>) {
    let text = std::fs::read_to_string(kept_file()).unwrap_or_default();
    let mut version = 0;
    let mut flags = BTreeMap::new();
    for line in text.lines() {
        let (key, rest) = line.split_once(' ').unwrap();
        if key == "flagger-version" {
            version = rest.parse().unwrap();
        } else {
            flags.insert(key.to_owned(), rest.to_owned());
        }
    }
    (version, flags)
}

fn write_kept(flags: &BTreeMap<String, String>) {
    let mut text = format!("flagger-version {FLAGGER_VERSION}\n");
    for (id, flags) in flags {
        text.push_str(&format!("{id} {flags}\n"));
    }
    std::fs::write(kept_file(), text).unwrap();
}

fn changes(kept: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let ids: BTreeSet<&String> = kept.keys().chain(now.keys()).collect();
    ids.into_iter()
        .filter(|id| kept.get(*id) != now.get(*id))
        .map(|id| {
            format!(
                "{id}: was {}, is {}",
                kept.get(id).map_or("not saved", String::as_str),
                now.get(id).map_or("not saved", String::as_str)
            )
        })
        .collect()
}

#[test]
fn the_flags_of_every_saved_response_are_as_kept() {
    let (kept_version, kept) = read_kept();
    let now = flags_now();
    let changed = changes(&kept, &now);
    if std::env::var_os(WRITE_AGAIN).is_some() {
        let judged_again = kept
            .iter()
            .any(|(id, was)| now.get(id).is_some_and(|is| is != was));
        assert!(
            FLAGGER_VERSION >= kept_version && (!judged_again || FLAGGER_VERSION > kept_version),
            "These flags changed, and the flagger version is still {kept_version}. Raise \
             FLAGGER_VERSION in crates/flagger/src/lib.rs first, then run make flags again.\n{}",
            changed.join("\n")
        );
        write_kept(&now);
        return;
    }
    assert!(
        changed.is_empty() && FLAGGER_VERSION == kept_version,
        "The flagger is at version {FLAGGER_VERSION} and {} was written at version \
         {kept_version}. Read every change below, raise FLAGGER_VERSION if any flag changed, \
         and run make flags.\n{}",
        kept_file().display(),
        changed.join("\n")
    );
}

#[test]
fn every_rule_flags_a_saved_response() {
    let records: Vec<CaptureRecord> = saved_responses().iter().map(record_of).collect();
    for (index, rule) in RULES.iter().enumerate() {
        assert!(
            records.iter().any(|record| rule.holds(record)),
            "rule {index} ({}) flags no saved response",
            rule.flag.as_str()
        );
    }
}
