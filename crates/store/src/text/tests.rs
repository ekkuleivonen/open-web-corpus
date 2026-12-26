use std::collections::BTreeSet;

use tantivy::query::{PhraseQuery, Query};

use super::*;
use crate::{CaptureRecord, RowsPolicy, Store, build_missing_rows, build_missing_rows_with};

const SITE: &str = "example.com";

fn running() -> AtomicBool {
    AtomicBool::new(false)
}

fn capture(store: &mut Store, path: &str, at: i64, change: impl FnOnce(&mut CaptureRecord)) {
    write(
        store,
        path,
        at,
        &format!("<p>words {path} v{at}</p>"),
        change,
    );
}

fn write(
    store: &mut Store,
    path: &str,
    at: i64,
    body: &str,
    change: impl FnOnce(&mut CaptureRecord),
) {
    let mut record = CaptureRecord::new(&format!("https://example.com/{path}"), at, "text");
    record.format = Some("html".into());
    record.http_status = Some(200);
    change(&mut record);
    let body = Some(body.as_bytes());
    store
        .record_response(&Segment::from_key(SITE), record, body, body)
        .unwrap();
}

fn build(dir: &Path) {
    build_missing_rows(dir, &running()).unwrap();
    build_missing_text(dir, &Readers::new(), &running()).unwrap();
}

fn found(text: &TextIndex, words: &str) -> BTreeSet<String> {
    let terms: Vec<_> = crate::words::asked(words)
        .into_iter()
        .flatten()
        .map(|(at, word)| (at, Term::from_field_text(text.fields.text, &word)))
        .collect();
    let query: Box<dyn Query> = match terms.as_slice() {
        [(_, only)] => Box::new(TermQuery::new(only.clone(), IndexRecordOption::Basic)),
        _ => Box::new(PhraseQuery::new_with_offset(terms)),
    };
    let searcher = text.reader.searcher();
    let found = searcher
        .search(&query, &tantivy::collector::DocSetCollector)
        .unwrap();
    let urls: Vec<String> = found
        .iter()
        .map(|&at| {
            let page: TantivyDocument = searcher.doc(at).unwrap();
            let url = page.get_first(text.fields.url).unwrap();
            url.as_str().unwrap().to_owned()
        })
        .collect();
    let unique: BTreeSet<_> = urls.iter().cloned().collect();
    assert_eq!(unique.len(), urls.len(), "a page appears twice");
    unique
}

fn pages(dir: &Path, words: &str) -> BTreeSet<String> {
    found(&TextIndex::open(dir).unwrap().0, words)
}

fn urls(paths: &[&str]) -> BTreeSet<String> {
    paths
        .iter()
        .map(|path| format!("https://example.com/{path}"))
        .collect()
}

#[test]
fn a_page_is_found_by_its_title_text_address_and_phrases_but_not_its_markup() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let body = "<title>Terms of use</title><script>tracker()</script>\
        <p class='legal'>You agree to mandatory arbi<b>tration</b>. 利用規約</p>";
    write(&mut store, "legal/terms", 1, body, |_| ());
    write(&mut store, "broken", 1, "{\"note\": \"kept text\"}", |r| {
        r.format = Some("json".into())
    });
    build(dir.path());
    let (text, _) = TextIndex::open(dir.path()).unwrap();
    for words in [
        "terms of use",
        "Mandatory ARBITRATION",
        "legal terms",
        "規約",
        "用",
    ] {
        assert_eq!(found(&text, words), urls(&["legal/terms"]), "{words}");
    }
    for words in [
        "tracker",
        "class",
        "arbitration mandatory",
        "use you",
        "規利",
    ] {
        assert_eq!(found(&text, words), urls(&[]), "{words}");
    }
    assert_eq!(found(&text, "kept text"), urls(&["broken"]));
}

#[test]
fn only_the_capture_pages_points_to_is_kept_however_captures_arrive() {
    let blocked = |r: &mut CaptureRecord| r.flag = Some("blocked".into());
    let moved = |r: &mut CaptureRecord| r.redirect_url = Some("https://example.com/new".into());
    let arrivals: [(&str, i64, u8); 9] = [
        ("late", 5, 0),
        ("late", 3, 0),
        ("blocked", 1, 0),
        ("blocked", 2, 1),
        ("moved", 1, 0),
        ("moved", 2, 2),
        ("back", 1, 0),
        ("back", 2, 2),
        ("back", 3, 0),
    ];
    for (reversed, step) in [(false, 1), (false, 4), (false, 9), (true, 1), (true, 9)] {
        let dir = crate::test_peer::folder().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let mut order = arrivals.to_vec();
        if reversed {
            order.reverse();
        }
        for some in order.chunks(step) {
            for &(path, at, kind) in some {
                capture(&mut store, path, at, |r| match kind {
                    1 => blocked(r),
                    2 => moved(r),
                    _ => (),
                });
            }
            build(dir.path());
        }
        let (text, _) = TextIndex::open(dir.path()).unwrap();
        let case = format!("reversed {reversed}, {step} at a time");
        assert_eq!(
            found(&text, "words"),
            urls(&["late", "blocked", "back"]),
            "{case}"
        );
        assert_eq!(found(&text, "v5"), urls(&["late"]), "{case}");
        assert_eq!(found(&text, "v3"), urls(&["back"]), "{case}");
        assert_eq!(found(&text, "v1"), urls(&["blocked"]), "{case}");
    }
}

#[test]
fn text_never_gets_ahead_of_the_tables_and_carries_on_where_it_stopped() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    capture(&mut store, "a", 1, |_| ());
    build_missing_text(dir.path(), &Readers::new(), &running()).unwrap();
    assert_eq!(pages(dir.path(), "words"), urls(&[]));
    build(dir.path());
    capture(&mut store, "b", 1, |_| ());
    build_missing_rows(dir.path(), &running()).unwrap();

    let mut builder =
        Builder::new(dir.path().into(), Readers::new(), ParseLimits::default()).unwrap();
    let segment = Segment::from_key(SITE);
    let mut batch = Batch::default();
    builder
        .gather(&segment, &mut batch, &running(), &mut |e| panic!("{e}"))
        .unwrap();
    let read: Vec<_> = batch
        .rows
        .iter()
        .map(|(_, r)| r.record.url.as_str())
        .collect();
    assert_eq!(read, ["https://example.com/b"]);
    assert!(builder.apply(batch, &AtomicBool::new(true)).is_err());
    assert_eq!(found(&builder.text, "words"), urls(&["a"]));
    while builder.pass(&running(), &mut |e| panic!("{e}")).unwrap() {}
    assert_eq!(found(&builder.text, "words"), urls(&["a", "b"]));

    capture(&mut store, "c", 1, |_| ());
    store.finish_index(&segment).unwrap();
    capture(&mut store, "d", 1, |_| ());
    build_missing_rows(dir.path(), &running()).unwrap();
    while builder.pass(&running(), &mut |e| panic!("{e}")).unwrap() {}
    assert_eq!(found(&builder.text, "words"), urls(&["a", "b", "c", "d"]));
}

#[test]
fn text_carries_on_after_the_inputs_are_rewritten_without_the_archive() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let readers = Readers::new();
    let mut builder =
        Builder::new(dir.path().into(), readers.clone(), ParseLimits::default()).unwrap();
    let mut pass = || while builder.pass(&running(), &mut |e| panic!("{e}")).unwrap() {};
    for (n, path) in ["a", "b", "c"].into_iter().enumerate() {
        capture(&mut store, path, n as i64, |_| ());
        build_missing_rows(dir.path(), &running()).unwrap();
        if path == "a" {
            pass();
        }
    }
    store.seal_site(SITE).unwrap();
    let files = store.sealed_chunks(SITE).unwrap();
    store.retain_index(SITE, &files).unwrap();
    assert!(store.transient(SITE));
    pass();
    assert!(!readers.damage.at(SITE));
    assert_eq!(found(&builder.text, "words"), urls(&["a", "b", "c"]));
}

#[test]
fn a_damaged_index_is_reported_and_rebuilt() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    capture(&mut store, "a", 1, |_| ());
    build(dir.path());
    let folder = TextIndex::folder(dir.path());
    let damage = |ends: &str| {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.to_string_lossy().ends_with(ends) {
                fs::write(path, b"damaged").unwrap();
            }
        }
    };
    for (at, ends) in (1..).zip(["meta.json", ".store", ".term", ".idx", ".fast"]) {
        damage(ends);
        assert!(TextIndex::is_damaged(dir.path()), "{ends}");
        capture(&mut store, "b", at, |_| ());
        build_missing_rows(dir.path(), &running()).unwrap();
        assert!(
            build_missing_text(dir.path(), &Readers::new(), &running()).is_err(),
            "{ends}"
        );
        assert!(!TextIndex::is_damaged(dir.path()), "{ends}");
        assert_eq!(pages(dir.path(), "words"), urls(&["a", "b"]), "{ends}");
    }
}

#[test]
fn a_running_builder_picks_up_new_tables() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let readers = Readers::new();
    let builder = TextBuilder::start(dir.path().into(), readers.clone(), |e| panic!("{e}"));
    let rows =
        crate::RowsBuilder::start_with(dir.path().into(), readers, RowsPolicy::default(), |e| {
            panic!("{e}")
        });
    store.tell_when_changed(rows.waker());
    capture(&mut store, "a", 1, |_| ());
    let started = std::time::Instant::now();
    let (schema, _) = schema();
    loop {
        assert!(started.elapsed().as_secs() < 20, "the page was not indexed");
        let indexed = tantivy::Index::open_in_dir(TextIndex::folder(dir.path()))
            .ok()
            .filter(|index| index.schema() == schema)
            .and_then(|index| index.reader().ok())
            .is_some_and(|reader| reader.searcher().num_docs() == 2);
        if indexed {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop((rows, builder));
    assert_eq!(pages(dir.path(), "words"), urls(&["a"]));
}

#[test]
fn many_small_sites_share_batches() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    for n in 0..30 {
        let site = format!("site{n}.com");
        let mut record = CaptureRecord::new(&format!("https://{site}/"), 1, "text");
        record.format = Some("html".into());
        record.http_status = Some(200);
        let body = Some("<p>words</p>".as_bytes());
        store
            .record_response(&Segment::from_key(&site), record, body, body)
            .unwrap();
    }
    build_missing_rows_with(dir.path(), RowsPolicy::default(), &running()).unwrap();
    let mut builder =
        Builder::new(dir.path().into(), Readers::new(), ParseLimits::default()).unwrap();
    builder.pass(&running(), &mut |e| panic!("{e}")).unwrap();
    assert_eq!(found(&builder.text, "words").len(), 30);
    assert_eq!(builder.text.reader.searcher().segment_readers().len(), 1);
}

#[test]
fn the_check_covers_files_merged_since_the_index_was_last_opened() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let readers = Readers::new();
    let mut builder =
        Builder::new(dir.path().into(), readers.clone(), ParseLimits::default()).unwrap();
    for (at, path) in [(1, "a"), (2, "b")] {
        capture(&mut store, path, at, |_| ());
        build_missing_rows(dir.path(), &running()).unwrap();
        builder.pass(&running(), &mut |e| panic!("{e}")).unwrap();
    }
    let searcher = builder.text.reader.searcher();
    let parts: Vec<_> = searcher
        .segment_readers()
        .iter()
        .map(|reader| reader.segment_id())
        .collect();
    assert_eq!(parts.len(), 2);
    let merged = builder.text.writer.merge(&parts).wait().unwrap().unwrap();
    readers.check_text().unwrap();
    let file = format!("{}.idx", merged.id().uuid_string());
    let file = TextIndex::folder(dir.path()).join(file);
    let mut bytes = fs::read(&file).unwrap();
    bytes[0] ^= 1;
    fs::write(file, bytes).unwrap();
    assert!(readers.check_text().is_err());
}

#[test]
fn new_pages_of_a_damaged_site_get_rows_and_search_results_without_repeated_work() {
    for (tables, text) in [(true, true), (false, false), (true, false)] {
        let dir = crate::test_peer::folder().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        capture(&mut store, "old", 1, |_| ());
        let file = store.seal().unwrap().unwrap();
        drop(store);
        if tables {
            build_missing_rows(dir.path(), &running()).unwrap();
        }
        if text {
            build_missing_text(dir.path(), &Readers::new(), &running()).unwrap();
        }
        let mut bytes = fs::read(&file).unwrap();
        bytes[0] ^= 1;
        fs::write(&file, &bytes).unwrap();
        let readers = Readers::new();
        let mut store = Store::open(dir.path()).unwrap();
        store.track_publications(readers.clone());
        assert!(store.verify().is_err());
        capture(&mut store, "new", 2, |_| ());
        capture(&mut store, "more", 3, |_| ());
        let failures = Arc::new(AtomicUsize::new(0));
        let failed = failures.clone();
        let rows = crate::RowsBuilder::start(dir.path().into(), readers.clone(), move |_| {
            failed.fetch_add(1, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        while !rows.is_waiting() {
            assert!(started.elapsed().as_secs() < 10);
            thread::yield_now();
        }
        let segment = Segment::from_key(SITE);
        let (view, _) = crate::ReadView::open(dir.path(), segment.clone(), None).unwrap();
        assert_eq!(
            view.ready,
            2 + u64::from(tables),
            "tables {tables}, text {text}"
        );
        assert_eq!(failures.load(Ordering::Relaxed), usize::from(!tables));
        let mut builder =
            Builder::new(dir.path().into(), readers.clone(), ParseLimits::default()).unwrap();
        assert!(!builder.pass(&running(), &mut |_| {}).unwrap());
        assert_eq!(found(&builder.text, "new"), urls(&["new"]));
        assert_eq!(found(&builder.text, "more"), urls(&["more"]));
        assert_eq!(
            readers.enter().text_processed(&segment).unwrap(),
            2 + u64::from(text)
        );
        drop(builder);
        let mut builder =
            Builder::new(dir.path().into(), readers.clone(), ParseLimits::default()).unwrap();
        assert!(!builder.pass(&running(), &mut |_| {}).unwrap());
        assert_eq!(found(&builder.text, "new"), urls(&["new"]));
        assert!(store.damaged(SITE));
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[cfg(unix)]
#[test]
fn an_incomplete_site_listing_cannot_delete_search_entries() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    capture(&mut store, "saved", 1, |_| ());
    drop(store);
    build(dir.path());
    let folder = dir.path().join("parts/-example.com");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    let readers = Readers::new();
    let result = build_missing_text(dir.path(), &readers, &running());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    assert_eq!(pages(dir.path(), "words"), urls(&["saved"]));
    assert!(!readers.damage.at(SITE));
}

#[test]
fn a_segment_let_go_while_the_text_is_built_is_not_damaged() {
    let dir = crate::test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let sites = [SITE, "example.org"];
    for site in sites {
        let record = CaptureRecord::new(&format!("https://{site}/"), 1, "text");
        let segment = Segment::from_key(site);
        store.record_response(&segment, record, None, None).unwrap();
    }
    build_missing_rows(dir.path(), &running()).unwrap();
    while let Some(file) = store.seal().unwrap() {
        fs::write(file, b"damaged").unwrap();
    }
    let readers = Readers::new();
    let mut builder =
        Builder::new(dir.path().into(), readers.clone(), ParseLimits::default()).unwrap();
    let mut errors = 0;
    let mut let_go = |_| {
        errors += 1;
        for site in sites.into_iter().filter(|site| !readers.damage.at(site)) {
            let _ = fs::remove_dir_all(dir.path().join(format!("parts/-{site}")));
        }
    };
    builder.pass(&running(), &mut let_go).unwrap();
    assert_eq!(errors, 2);
    assert_eq!(
        sites
            .map(|site| readers.damage.at(site))
            .iter()
            .filter(|x| **x)
            .count(),
        1
    );
}
