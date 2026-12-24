mod fixture;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use owc_query::views::{FleetView, validate_save};
use owc_query::{QueryLimits, Value, ask, ask_snapshot, ask_with_views};
use owc_store::{
    CaptureRecord, ReadView, Readers, Segment, Store, build_missing_rows, build_missing_text,
};
use tempfile::TempDir;

struct Pages {
    dir: TempDir,
    store: Store,
    readers: Arc<Readers>,
}

impl Pages {
    fn new() -> Pages {
        let dir = tempfile::tempdir().unwrap();
        fixture::keys(dir.path());
        Pages {
            store: Store::open(dir.path()).unwrap(),
            dir,
            readers: Readers::new(),
        }
    }

    fn with(pages: &[(&str, &str)]) -> Pages {
        let mut all = Pages::new();
        for (url, html) in pages {
            all.add(url, 1, html);
        }
        all.build();
        all
    }

    fn add(&mut self, url: &str, at: i64, html: &str) {
        let mut record = CaptureRecord::new(url, at, "search");
        record.format = Some("html".into());
        record.http_status = Some(200);
        let segment = Segment::of(&url.parse().unwrap()).unwrap();
        let body = Some(html.as_bytes());
        self.store
            .record_response(&segment, record, body, body)
            .unwrap();
    }

    fn build(&self) {
        let running = AtomicBool::new(false);
        build_missing_rows(self.dir.path(), &running).unwrap();
        build_missing_text(self.dir.path(), &self.readers, &running).unwrap();
    }

    async fn ask(&self, sql: &str) -> Result<Vec<Vec<Value>>, String> {
        Ok(asked(self.dir.path(), sql, &self.readers).await?.0)
    }

    async fn urls(&self, sql: &str) -> Vec<String> {
        let rows = self.ask(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        rows.iter().map(|row| text(&row[0])).collect()
    }
}

async fn asked(
    dir: &Path,
    sql: &str,
    readers: &Arc<Readers>,
) -> Result<(Vec<Vec<Value>>, String), String> {
    let limits = QueryLimits::of_this_machine().unwrap();
    let mut answer = ask(dir, sql, limits, readers).await?;
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch?);
    }
    Ok((rows, answer.cost.display()))
}

fn text(value: &Value) -> String {
    match value {
        Value::Text(text) => text.clone(),
        other => panic!("{other:?} is not text"),
    }
}

fn legal() -> Pages {
    Pages::with(&[
        (
            "https://a.test/terms",
            "<title>Terms</title><p>You accept mandatory arbitration. Your privacy matters.</p>",
        ),
        (
            "https://www.a.test/old",
            "<p>Arbitration is not mandatory. Privacy first.</p>",
        ),
        (
            "https://b.test/terms",
            "<p>Mandatory arbitration, mandatory arbitration, privacy.</p>",
        ),
        ("https://b.test/jp", "<p>利用規約に同意します。AI法</p>"),
    ])
}

#[tokio::test]
async fn a_search_returns_the_pages_with_every_word_and_phrase_best_first() {
    let pages = legal();
    let rows = pages
        .ask(
            "SELECT url, format, site, title, snippet, observed_at, host, score \
             FROM search('\"mandatory arbitration\" privacy') ORDER BY score DESC",
        )
        .await
        .unwrap();
    let found: Vec<Vec<Value>> = rows.iter().map(|row| row[..6].to_vec()).collect();
    let words = |words: &str| Value::Text(words.into());
    let at = words("1970-01-01T00:00:00.000000001Z");
    assert_eq!(
        found,
        [
            vec![
                words("https://b.test/terms"),
                words("html"),
                words("b.test"),
                Value::Null,
                words("Mandatory arbitration, mandatory arbitration, privacy"),
                at.clone(),
            ],
            vec![
                words("https://a.test/terms"),
                words("html"),
                words("a.test"),
                words("Terms"),
                words("You accept mandatory arbitration. Your privacy matters"),
                at,
            ],
        ]
    );
    for (search, expected) in [
        ("arbitration", 3),
        ("規約", 1),
        ("法", 1),
        ("AI法 同意", 1),
        ("a.test/terms", 1),
        ("arbitration 規約", 0),
    ] {
        let count = pages
            .ask(&format!("SELECT count(*) FROM search('{search}')"))
            .await
            .unwrap();
        assert_eq!(count, [[Value::Integer(expected)]], "{search}");
    }
}

#[tokio::test]
async fn a_filter_is_applied_before_the_best_are_picked_and_no_limit_means_every_match() {
    let mut pages = Pages::new();
    for n in 0..150 {
        let words = "widget ".repeat(1 + n % 7);
        pages.add(&format!("https://big.test/{n}"), 1, &words);
    }
    for n in 0..4 {
        let words = format!("widget {}", "other ".repeat(30 + n));
        pages.add(&format!("https://small.test/{n}"), 1, &words);
    }
    pages.build();
    let best = pages
        .urls("SELECT url FROM search('widget') WHERE site = 'small.test' ORDER BY score DESC LIMIT 2")
        .await;
    assert_eq!(best, ["https://small.test/0", "https://small.test/1"]);
    let everything = pages
        .urls("SELECT url FROM search('widget') ORDER BY score DESC")
        .await;
    assert_eq!(everything.len(), 154);
    for sql in [
        "SELECT url FROM search('widget') ORDER BY score DESC LIMIT 100",
        "SELECT url FROM search('widget') LIMIT 100",
        "SELECT url FROM search('widget') ORDER BY score DESC, url LIMIT 100",
        "SELECT url FROM (SELECT url, score, snippet FROM search('widget')) \
         WHERE snippet LIKE 'widget%' ORDER BY score DESC LIMIT 100",
    ] {
        assert_eq!(pages.urls(sql).await, everything[..100], "{sql}");
    }
    let (_, plan) = asked(
        pages.dir.path(),
        "SELECT url, snippet FROM search('widget') ORDER BY score DESC LIMIT 5",
        &pages.readers,
    )
    .await
    .unwrap();
    assert!(plan.contains("most=5"), "{plan}");
    assert!(!plan.contains("SortExec"), "{plan}");
}

#[tokio::test]
async fn a_search_joins_to_the_other_tables() {
    let pages = legal();
    let rows = pages
        .ask(
            "SELECT s.url, d.text FROM search('privacy') s JOIN dom d USING (capture_id) \
             WHERE d.name = 'title'",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        [[
            Value::Text("https://a.test/terms".into()),
            Value::Text("Terms".into())
        ]]
    );
}

#[tokio::test]
async fn a_search_that_cannot_be_answered_is_an_error_and_never_an_empty_answer() {
    let pages = legal();
    for (sql, expected) in [
        ("SELECT * FROM search('')", "at least one word"),
        ("SELECT * FROM search('!?')", "at least one word"),
        ("SELECT * FROM search(1)", "one piece of text"),
        ("SELECT * FROM search('a', 'b')", "one piece of text"),
    ] {
        let error = pages.ask(sql).await.unwrap_err();
        assert!(error.contains(expected), "{sql}: {error}");
    }
    let error = asked(
        pages.dir.path(),
        "SELECT url FROM search('privacy')",
        &Readers::new(),
    )
    .await
    .unwrap_err();
    assert!(error.contains("text index is not open"), "{error}");
}

#[tokio::test]
async fn a_fleet_view_can_search() {
    let pages = legal();
    let view = FleetView {
        name: "arbitration".into(),
        sql: "SELECT url, site, score FROM search('\"mandatory arbitration\"')".into(),
        description: String::new(),
        column_descriptions: Default::default(),
    };
    validate_save(&[], &view).await.unwrap();
    let limits = QueryLimits::of_this_machine().unwrap();
    let mut answer = ask_with_views(
        pages.dir.path(),
        "SELECT url FROM views.arbitration WHERE site = 'a.test'",
        limits,
        &pages.readers,
        &[view],
    )
    .await
    .unwrap();
    let rows = answer.next_rows().await.unwrap().unwrap();
    assert_eq!(rows, [[Value::Text("https://a.test/terms".into())]]);
}

#[tokio::test]
async fn different_searches_in_one_question_keep_their_own_words() {
    let pages = legal();
    let rows = pages
        .ask(
            "SELECT (SELECT count(*) FROM search('mandatory')) AS a, \
             (SELECT count(*) FROM search('規約')) AS b, \
             (SELECT count(*) FROM search('mandatory')) AS c",
        )
        .await
        .unwrap();
    let count = Value::Integer;
    assert_eq!(rows, [[count(3), count(1), count(3)]]);
    let either = "SELECT url FROM captures \
        WHERE EXISTS (SELECT 1 FROM search('nowhere')) OR EXISTS (SELECT 1 FROM search('法'))";
    assert_eq!(pages.urls(either).await.len(), 4);
    let both = "SELECT url FROM search('arbitration') WHERE url IN \
        (SELECT url FROM search('terms')) ORDER BY url";
    let expected = ["https://a.test/terms", "https://b.test/terms"];
    assert_eq!(pages.urls(both).await, expected);
}

#[tokio::test]
async fn unquoted_words_are_separate_and_a_word_too_long_to_keep_is_refused() {
    let pages = legal();
    for (search, expected) in [
        ("mandatory,privacy", 3),
        ("mandatory-arbitration", 3),
        ("\"mandatory-arbitration\"", 2),
        ("利規", 0),
    ] {
        let sql = format!("SELECT url FROM search('{search}')");
        assert_eq!(pages.urls(&sql).await.len(), expected, "{search}");
    }
    let long = format!("SELECT url FROM search('mandatory {}')", "a".repeat(129));
    let error = pages.ask(&long).await.unwrap_err();
    assert!(error.contains("more than 128 characters"), "{error}");
}

#[tokio::test]
async fn a_page_the_parser_gave_up_on_never_shows_its_markup() {
    let html = format!("<script>needle</script>{}shown", "<div>".repeat(520));
    let pages = Pages::with(&[("https://a.test/deep", &html)]);
    let found = pages.urls("SELECT url FROM search('needle')").await;
    assert!(found.is_empty());
    let by_address = "SELECT url FROM search('deep') WHERE snippet IS NULL";
    assert_eq!(pages.urls(by_address).await, ["https://a.test/deep"]);
}

#[tokio::test]
async fn a_search_reads_the_text_index_as_it_was_when_the_question_began() {
    let mut pages = Pages::with(&[("https://a.test/", "before")]);
    let guard = pages.readers.enter();
    let segment = Segment::from_key("a.test");
    let (_, read) = ReadView::open(pages.dir.path(), segment, Some(&guard)).unwrap();
    let files = read.ready_files(&guard).unwrap();
    pages.add("https://a.test/", 2, "after");
    pages.build();
    let limits = QueryLimits::of_this_machine().unwrap();
    for (word, expected) in [("after", 0), ("before", 1)] {
        let sql = format!("SELECT s.url FROM search('{word}') s JOIN captures USING (capture_id)");
        let deadline = tokio::time::Instant::now() + limits.time;
        let files = vec![files.clone()];
        let mut answer = ask_snapshot(files, &sql, limits, deadline, guard.clone())
            .await
            .unwrap();
        let mut rows = 0;
        while let Some(batch) = answer.next_rows().await {
            rows += batch.unwrap().len();
        }
        assert_eq!(rows, expected, "{word}");
    }
    assert_eq!(pages.urls("SELECT url FROM search('after')").await.len(), 1);
}

#[tokio::test]
async fn damage_that_still_decodes_is_an_error_and_never_no_matches() {
    use std::os::unix::fs::FileExt;
    let pages = legal();
    let sql = "SELECT url FROM search('privacy')";
    assert_eq!(pages.urls(sql).await.len(), 3);
    let folder = fs::read_dir(pages.dir.path().join("index/search"));
    let folder = folder.unwrap().next().unwrap().unwrap().path();
    let files = || fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path());
    let postings = files().find(|p| p.extension().is_some_and(|e| e == "idx"));
    let postings = postings.unwrap();
    let byte = fs::read(&postings).unwrap()[0];
    let file = fs::OpenOptions::new().write(true).open(&postings).unwrap();
    file.write_all_at(&[byte ^ 1], 0).unwrap();
    let error = pages.ask(sql).await.unwrap_err();
    assert!(error.contains("does not match its checksum"), "{error}");
    file.write_all_at(&[byte], 0).unwrap();
    assert_eq!(pages.urls(sql).await.len(), 3);
    pages.readers.check_text().unwrap();
    fs::write(folder.join("meta.json"), b"broken").unwrap();
    assert!(pages.readers.check_text().is_err());
}

#[tokio::test]
async fn a_search_stays_within_the_memory_of_the_question() {
    let mut pages = Pages::new();
    for n in 0..100 {
        pages.add(&format!("https://a.test/{n}"), 1, "widget");
    }
    pages.build();
    let sql = "SELECT url FROM search('widget') WHERE url LIKE '%/7' ORDER BY score DESC LIMIT 1";
    let plenty = QueryLimits::of_this_machine().unwrap();
    for (memory, fits) in [(plenty.memory, true), (16 << 10, false)] {
        let limits = QueryLimits { memory, ..plenty };
        let mut answer = ask(pages.dir.path(), sql, limits, &pages.readers)
            .await
            .unwrap();
        let first = answer.next_rows().await.unwrap();
        assert_eq!(first.is_ok(), fits, "{first:?}");
        if let Err(error) = first {
            assert!(error.contains("of memory"), "{error}");
        }
    }
    let page = format!("<title>{}</title>needle", "a".repeat(512 << 10));
    let large = Pages::with(&[("https://a.test/", &page)]);
    let sql = "SELECT length(title) FROM search('needle') WHERE url LIKE '%test/%' LIMIT 1";
    for (memory, fits) in [(plenty.memory, true), (64 << 10, false)] {
        let limits = QueryLimits { memory, ..plenty };
        let mut answer = ask(large.dir.path(), sql, limits, &large.readers)
            .await
            .unwrap();
        let first = answer.next_rows().await.unwrap();
        assert_eq!(first.is_ok(), fits, "{first:?}");
    }
    let sql = "SELECT score FROM search('needle') WHERE score > 0 LIMIT 1";
    let limits = QueryLimits {
        memory: 64 << 10,
        ..plenty
    };
    let mut answer = ask(large.dir.path(), sql, limits, &large.readers)
        .await
        .unwrap();
    assert!(answer.next_rows().await.unwrap().is_ok());
    let one_site = "SELECT url FROM search('widget') WHERE site = 'a.test' LIMIT 3";
    let (_, plan) = asked(pages.dir.path(), one_site, &pages.readers)
        .await
        .unwrap();
    assert!(plan.contains("most=3, sites=1"), "{plan}");
    assert!(!plan.contains("filter="), "{plan}");
}

fn text_file(pages: &Pages, ends: &str) -> PathBuf {
    let folder = fs::read_dir(pages.dir.path().join("index/search"));
    let folder = folder.unwrap().next().unwrap().unwrap().path();
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|found| found == ends))
        .unwrap()
}

#[tokio::test]
async fn a_shortened_index_file_is_an_error_and_does_not_stop_the_peer() {
    let pages = legal();
    fs::write(text_file(&pages, "idx"), []).unwrap();
    let error = pages
        .ask("SELECT url FROM search('mandatory')")
        .await
        .unwrap_err();
    assert!(error.contains("does not match its checksum"), "{error}");
}

#[tokio::test]
async fn the_index_check_reads_the_files_on_disk_even_without_a_list_of_them() {
    let pages = legal();
    let file = text_file(&pages, "idx");
    let sound = fs::read(&file).unwrap();
    let mut damaged = sound.clone();
    damaged[0] ^= 1;
    let put = |bytes: &[u8]| {
        let new = file.with_extension("new");
        fs::write(&new, bytes).unwrap();
        fs::rename(new, &file).unwrap();
    };
    put(&damaged);
    assert!(pages.readers.check_text().is_err());
    put(&sound);
    pages.readers.check_text().unwrap();

    fs::remove_file(file.with_file_name(".managed.json")).unwrap();
    put(&damaged);
    let readers = Readers::new();
    let running = AtomicBool::new(false);
    let error = build_missing_text(pages.dir.path(), &readers, &running).unwrap_err();
    assert!(error.to_string().contains("checksum"), "{error}");
    readers.check_text().unwrap();
    let rows = asked(
        pages.dir.path(),
        "SELECT url FROM search('mandatory')",
        &readers,
    );
    assert_eq!(rows.await.unwrap().0.len(), 3);
}

#[tokio::test]
async fn a_page_held_only_by_a_later_segment_is_found_in_the_store() {
    let mut pages = Pages::new();
    let url = (0..)
        .map(|n| format!("https://site.test/{n}"))
        .find(|url| owc_ranking::segment_of_address(url, 2) == 1)
        .unwrap();
    let mut record = CaptureRecord::new(&url, 1, "search");
    record.format = Some("html".into());
    record.http_status = Some(200);
    let body = Some(b"words".as_slice());
    pages
        .store
        .record_response(&Segment::from_key("site.test/1"), record, body, body)
        .unwrap();
    pages.build();
    assert_eq!(pages.urls("SELECT url FROM search('words')").await, [url]);
}

#[tokio::test]
async fn a_cancelled_count_stops_before_it_reads_the_pages() {
    let pages = legal();
    for word in ["absent", "privacy"] {
        let segments = [(Segment::from_key("a.test"), 1)];
        let guard = pages.readers.enter();
        let counts = owc_query::count_words(&[word.into()], &segments, &guard, &|| false);
        assert!(counts.is_err(), "{counts:?}");
    }
    pages.readers.check_text().unwrap();
}
