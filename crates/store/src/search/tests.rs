use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::{CaptureRecord, Store, build_missing_rows, build_missing_text};

fn page(store: &mut Store, segment: &str, url: &str, html: &str) {
    let mut record = CaptureRecord::new(url, 1, "search");
    record.format = Some("html".into());
    record.http_status = Some(200);
    let body = Some(html.as_bytes());
    store
        .record_response(&Segment::from_key(segment), record, body, body)
        .unwrap();
}

fn build(dir: &Path) -> Arc<Readers> {
    let readers = Readers::new();
    let running = AtomicBool::new(false);
    build_missing_rows(dir, &running).unwrap();
    build_missing_text(dir, &readers, &running).unwrap();
    readers
}

fn segments(keys: &[&str], count: u32) -> Vec<(Segment, u32)> {
    keys.iter()
        .map(|key| (Segment::from_key(key), count))
        .collect()
}

fn best(
    pages: &SearchedPages,
    search: &Search,
    counts: &WordCounts,
    most: Option<usize>,
) -> Vec<(u64, String)> {
    pages
        .best(search, counts, most, |_| true)
        .unwrap()
        .into_iter()
        .map(|found| (found.score.to_bits(), pages.page(found, true).unwrap().url))
        .collect()
}

#[test]
fn the_order_is_the_same_however_the_segments_are_shared_out() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let sites = ["a.test", "b.test", "c.test", "d.test"];
    for (n, site) in (0..).zip(sites.into_iter().cycle().take(60)) {
        let html = format!(
            "{} {} {}",
            "rare ".repeat(n % 3),
            "common ".repeat(1 + n % 2),
            "other ".repeat(n / 20 + n % 4)
        );
        page(&mut store, site, &format!("https://{site}/{n}"), &html);
    }
    let readers = build(dir.path());
    let search = Search::parse("common rare \"rare common\"").unwrap();
    let mut expected: Option<Vec<(u64, String)>> = None;
    for groups in [
        vec![&sites[..]],
        vec![&sites[..1], &sites[1..]],
        vec![&sites[2..], &sites[..2]],
        vec![&sites[3..], &sites[2..3], &sites[1..2], &sites[..1]],
    ] {
        let peers: Vec<SearchedPages> = groups
            .iter()
            .map(|keys| {
                SearchedPages::open(&readers.enter(), &segments(keys, 1), &|| true).unwrap()
            })
            .collect();
        let mut counts = WordCounts::default();
        for peer in &peers {
            counts.add(&peer.count(&search, &|| true).unwrap()).unwrap();
        }
        assert_eq!(counts.pages, 60);
        assert_eq!(counts.pages_with, [60, 40]);
        for most in [None, Some(7)] {
            let mut merged: Vec<_> = peers
                .iter()
                .flat_map(|peer| best(peer, &search, &counts, most))
                .collect();
            merged.sort_by_key(|found| Reverse(found.0));
            merged.truncate(most.unwrap_or(usize::MAX));
            let all = expected.get_or_insert_with(|| merged.clone());
            assert_eq!(all.len(), 40);
            assert_eq!(merged, all[..merged.len()]);
        }
    }
    let mut scores: Vec<u64> = expected.unwrap().iter().map(|found| found.0).collect();
    scores.dedup();
    assert_eq!(scores.len(), 40, "two pages share a score");
}

#[test]
fn a_page_that_moved_in_a_split_is_answered_only_by_its_new_segment() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let moved = (0..)
        .map(|n| format!("https://a.test/{n}"))
        .find(|url| owc_ranking::segment_of_address(url, 2) == 1)
        .unwrap();
    page(&mut store, "a.test", &moved, "words before");
    page(&mut store, "a.test/1", &moved, "words after");
    let readers = build(dir.path());
    let both = SearchedPages::open(
        &readers.enter(),
        &segments(&["a.test", "a.test/1"], 2),
        &|| true,
    )
    .unwrap();
    for (words, expected) in [("words", 1), ("after", 1), ("before", 0)] {
        let search = Search::parse(words).unwrap();
        let counts = both.count(&search, &|| true).unwrap();
        assert_eq!(counts.pages_with, [expected], "{words}");
        let found = both.best(&search, &counts, None, |_| true).unwrap();
        assert_eq!(found.len() as u64, expected, "{words}");
    }
}

#[test]
fn a_search_that_meets_damage_fails_and_has_the_index_rebuilt() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    page(&mut store, "a.test", "https://a.test/", "some words");
    for ends in [".term", ".store"] {
        let readers = build(dir.path());
        let folder = fs::read_dir(dir.path().join("index/search"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let pages =
            SearchedPages::open(&readers.enter(), &segments(&["a.test"], 1), &|| true).unwrap();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.to_string_lossy().ends_with(ends) {
                use std::os::unix::fs::FileExt;
                let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
                let length = file.metadata().unwrap().len() as usize;
                file.write_all_at(&vec![0xff; length], 0).unwrap();
            }
        }
        let search = Search::parse("words").unwrap();
        let read = || {
            let counts = pages.count(&search, &|| true)?;
            let found = pages.best(&search, &counts, None, |_| true)?;
            found
                .iter()
                .map(|&found| pages.page(found, true))
                .collect::<io::Result<Vec<_>>>()
        };
        let failure = read();
        assert!(failure.is_err(), "{ends}: {:?}", failure.map(|p| p.len()));
        let running = AtomicBool::new(false);
        let error = build_missing_text(dir.path(), &readers, &running).unwrap_err();
        assert!(
            error.to_string().contains("search could not read"),
            "{error}"
        );
        let pages =
            SearchedPages::open(&readers.enter(), &segments(&["a.test"], 1), &|| true).unwrap();
        assert_eq!(
            pages.count(&search, &|| true).unwrap().pages_with,
            [1],
            "{ends}"
        );
    }
}

#[test]
fn a_healthy_index_passes_its_check_while_captures_arrive() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let readers = Readers::new();
    readers.check_text().unwrap();
    let fail = |error: io::Error| panic!("{error}");
    let text = crate::TextBuilder::start(dir.path().into(), readers.clone(), fail);
    let rows = crate::RowsBuilder::start_with(
        dir.path().into(),
        readers.clone(),
        crate::RowsPolicy::default(),
        fail,
    );
    store.tell_when_changed(rows.waker());
    let segment = Segment::from_key("a.test");
    for n in 1..=60 {
        let url = format!("https://a.test/{}", n % 7);
        page(&mut store, "a.test", &url, "words");
        let started = std::time::Instant::now();
        while readers.enter().text_processed(&segment).unwrap_or(0) < n {
            readers.check_text().unwrap();
            assert!(
                started.elapsed().as_secs() < 20,
                "capture {n} was not indexed"
            );
        }
    }
    drop((rows, text));
}
