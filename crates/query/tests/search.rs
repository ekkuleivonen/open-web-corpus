mod fixture;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use owc_query::views::{FleetView, validate_save};
use owc_query::{QueryLimits, Value, ask, ask_with_views};
use owc_store::{CaptureRecord, Readers, Segment, Store, build_missing_rows, build_missing_text};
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
            "SELECT url, host, site, title, snippet, observed_at, score \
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
                words("b.test"),
                words("b.test"),
                Value::Null,
                words("Mandatory arbitration, mandatory arbitration, privacy"),
                at.clone(),
            ],
            vec![
                words("https://a.test/terms"),
                words("a.test"),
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
