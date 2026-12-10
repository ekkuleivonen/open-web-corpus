use std::fs;
use std::path::{Path, PathBuf};

use owc_query::{Answer, run};
use owc_store::{CaptureRecord, Part, Store};

const WRITE_AGAIN: &str = "OWC_WRITE_ANSWERS";

const QUESTIONS: &[&str] = &[
    "SELECT * FROM captures ORDER BY url",
    "SELECT url, http_status, error FROM captures WHERE host = 'shop.example.com' AND NOT is_complete ORDER BY url",
    "SELECT site, host, count(*) AS captures, sum(byte_length) AS bytes FROM captures GROUP BY site, host ORDER BY host",
    "SELECT url, path, query FROM captures WHERE query IS NOT NULL",
    "SELECT NULL AS nothing, '' AS empty",
    "SELECT * FROM pages ORDER BY url",
];

struct Fetch {
    url: &'static str,
    requested: Option<&'static str>,
    status: Option<u16>,
    error: Option<&'static str>,
    redirect: Option<&'static str>,
    document: Option<&'static str>,
}

const FETCHES: &[Fetch] = &[
    Fetch {
        requested: None,
        url: "https://example.com/",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("<h1>Example</h1>"),
    },
    Fetch {
        requested: Some("https://EXAMPLE.com:443/search?q=owc"),
        url: "https://example.com/search?q=owc",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("<p>no results</p>"),
    },
    Fetch {
        requested: None,
        url: "https://example.com/old",
        status: Some(301),
        error: None,
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://shop.example.com/pricing",
        status: Some(503),
        error: Some("http_error"),
        redirect: None,
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://shop.example.com/cart",
        status: None,
        error: Some("network_error"),
        redirect: None,
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://example.org/data.json",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("{\"a\":1}"),
    },
    Fetch {
        requested: None,
        url: "https://example.com/moved",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("<p>here for now</p>"),
    },
    Fetch {
        requested: None,
        url: "https://example.com/back",
        status: Some(301),
        error: None,
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://example.com/",
        status: Some(500),
        error: Some("http_error"),
        redirect: None,
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://example.com/moved",
        status: Some(301),
        error: None,
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        requested: None,
        url: "https://example.com/back",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("<p>back again</p>"),
    },
];

fn site_of(url: &str) -> &'static str {
    if url.contains("example.org") {
        "example.org"
    } else {
        "example.com"
    }
}

fn record(store: &mut Store, at: i64, fetch: &Fetch) -> Part {
    let part = Part::whole_site(site_of(fetch.url));
    let mut record = CaptureRecord::new(fetch.url, at, "crawl-1");
    if let Some(requested) = fetch.requested {
        record.requested_url = requested.to_owned();
    }
    record.http_status = fetch.status;
    record.error = fetch.error.map(str::to_owned);
    record.redirect_url = fetch.redirect.map(str::to_owned);
    if fetch.document.is_some() {
        let (media_type, format) = if fetch.url.ends_with(".json") {
            ("application/json", "json")
        } else {
            ("text/html", "html")
        };
        record.media_type = Some(media_type.to_owned());
        record.format = Some(format.to_owned());
    }
    store
        .record(&part, record, fetch.document.map(str::as_bytes))
        .unwrap();
    part
}

fn store_with_one_open_capture(dir: &Path) {
    fs::write(dir.join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir).unwrap();
    let mut parts = Vec::new();
    for (index, fetch) in FETCHES.iter().enumerate() {
        let at = 1_780_000_000_000_000_000 + index as i64 * 1_000_000_000;
        parts.push(record(&mut store, at, fetch));
    }
    parts.dedup();
    for part in &parts {
        store.seal(part).unwrap();
    }
    let unsealed = Fetch {
        requested: None,
        url: "https://example.com/not-sealed-yet",
        status: Some(200),
        error: None,
        redirect: None,
        document: Some("<p>open</p>"),
    };
    record(&mut store, 1_790_000_000_000_000_000, &unsealed);
}

fn rendered(question: &str, answer: &Answer) -> String {
    let mut text = format!("> {question}\n{}\n", answer.columns.join(" | "));
    for row in &answer.rows {
        let cells: Vec<&str> = row
            .iter()
            .map(|cell| cell.as_deref().unwrap_or("NULL"))
            .collect();
        text.push_str(&cells.join(" | "));
        text.push('\n');
    }
    text
}

fn kept_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("answers.txt")
}

#[tokio::test]
async fn questions_over_a_small_store_give_the_kept_answers() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let mut all = Vec::new();
    for question in QUESTIONS {
        let answer = run(dir.path(), question).await.unwrap();
        all.push(rendered(question, &answer));
    }
    let all = all.join("\n");
    if std::env::var_os(WRITE_AGAIN).is_some() {
        fs::write(kept_file(), &all).unwrap();
        return;
    }
    let kept = fs::read_to_string(kept_file()).unwrap_or_default();
    assert!(
        kept == all,
        "the answers changed; if that is meant, run `make query-answers` and read the diff\n\n{all}"
    );
}

#[tokio::test]
async fn a_store_with_nothing_sealed_answers_with_no_rows() {
    let dir = tempfile::tempdir().unwrap();
    for question in [
        "SELECT host, url FROM captures",
        "SELECT * FROM captures ORDER BY url",
    ] {
        let answer = run(dir.path(), question).await.unwrap();
        assert!(answer.rows.is_empty(), "{question}");
    }
}

#[tokio::test]
async fn only_questions_are_answered() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let outside = dir.path().join("outside.csv");
    fs::write(&outside, "secret\n").unwrap();
    let outside = outside.display();
    for statement in [
        format!("CREATE EXTERNAL TABLE stolen STORED AS CSV LOCATION '{outside}'"),
        format!("SELECT * FROM '{outside}'"),
        "CREATE TABLE copied AS SELECT * FROM captures".to_owned(),
        "INSERT INTO captures (url) VALUES ('https://example.com/forged')".to_owned(),
        format!("COPY (SELECT * FROM captures) TO '{outside}'"),
        "SET datafusion.execution.batch_size = 1".to_owned(),
    ] {
        assert!(
            run(dir.path(), &statement).await.is_err(),
            "{statement} was not refused"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("outside.csv")).unwrap(),
        "secret\n"
    );
}

#[tokio::test]
async fn a_segment_in_another_sites_part_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let parts = dir.path().join("parts");
    let segment = fs::read_dir(parts.join("-example.org/-"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "parquet")
        })
        .unwrap();
    fs::rename(
        &segment,
        parts
            .join("-example.com/-")
            .join(segment.file_name().unwrap()),
    )
    .unwrap();
    let answer = run(dir.path(), "SELECT url, site FROM captures").await;
    assert!(answer.is_err(), "{answer:?}");
}
