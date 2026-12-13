#[path = "../../parse_program.rs"]
mod parse_program;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use owc_parse::{Format, ParseLimits, parse};
use owc_query::{QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Part, Readers, Store, build_missing_rows, header};
use url::Url;

const WRITE_AGAIN: &str = "OWC_WRITE_ANSWERS";

const QUESTIONS: &[&str] = &[
    "SELECT * FROM captures ORDER BY url, observed_at, capture_id",
    "SELECT url, http_status, flags FROM captures WHERE flagged ORDER BY url, observed_at, capture_id",
    "SELECT site, host, count(*) AS captures, sum(byte_length) AS bytes FROM captures GROUP BY site, host ORDER BY host",
    "SELECT url, path, query FROM captures WHERE query IS NOT NULL",
    "SELECT NULL AS nothing, '' AS empty",
    "SELECT * FROM pages ORDER BY url",
    "SELECT c.url, l.* FROM links l JOIN captures c USING (capture_id) ORDER BY c.url, c.observed_at, l.node_index",
    "SELECT c.url, d.* FROM documents d JOIN captures c USING (capture_id) WHERE c.url IN ('https://example.com/plain.txt', 'https://example.com/broken.xml', 'https://example.org/data.json') ORDER BY c.url",
    "SELECT c.url, d.parse_error FROM documents d JOIN captures c USING (capture_id) WHERE d.parse_error IS NOT NULL ORDER BY c.url",
    "SELECT c.url, j.* FROM json j JOIN captures c USING (capture_id) ORDER BY c.url, j.value_index",
    "SELECT c.url, j.path, j.array_indices[1] AS first_index, j.raw, j.string_value FROM json j JOIN captures c USING (capture_id) WHERE cardinality(j.array_indices) > 0 ORDER BY c.url, j.value_index",
    "SELECT c.url, v.* FROM csv v JOIN captures c USING (capture_id) ORDER BY c.url, v.row_index",
    "SELECT c.url, v.row_index, v.cells[1] AS first_cell, v.cells[2] AS second_cell FROM csv v JOIN captures c USING (capture_id) ORDER BY c.url, v.row_index",
    "SELECT * FROM hosts ORDER BY host",
    "SELECT host, links_to['example.org'] AS to_example_org, map_keys(links_to) AS sites FROM hosts ORDER BY host",
    "SELECT map_entries(links_to) AS entries, arrow_cast(map_keys(links_to), 'LargeList(Utf8)') AS large FROM hosts WHERE host = 'example.com'",
    "SELECT c.url, d.* FROM dom d JOIN captures c USING (capture_id) ORDER BY c.url, c.observed_at, d.capture_id, d.node_index",
    "SELECT c.url, d.node_index, d.attributes['href'] AS href, d.text FROM dom d JOIN captures c USING (capture_id) WHERE d.name = 'a' ORDER BY c.url, c.observed_at, d.node_index",
    "SELECT c.url, l.target_url FROM dom body JOIN links l ON l.capture_id = body.capture_id AND l.node_index BETWEEN body.node_index AND body.subtree_end_index JOIN captures c ON c.capture_id = body.capture_id WHERE body.name = 'body' ORDER BY c.url, c.observed_at, l.node_index",
    "SELECT avg(byte_length) AS mean, CAST(max(http_status) AS SMALLINT) AS small, CAST(1 AS BIGINT UNSIGNED) AS unsigned, CAST(18446744073709551615 AS BIGINT UNSIGNED) AS huge FROM captures",
];

struct Fetch {
    second: i64,
    url: &'static str,
    requested: Option<&'static str>,
    status: Option<u16>,
    flag: Option<&'static str>,
    headers: &'static [(&'static str, &'static str)],
    redirect: Option<&'static str>,
    document: Option<&'static str>,
}

const FETCHES: &[Fetch] = &[
    Fetch {
        second: 0,
        requested: None,
        url: "https://example.com/",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<h1>Example</h1>"),
    },
    Fetch {
        second: 1,
        requested: Some("https://EXAMPLE.com:443/search?q=owc"),
        url: "https://example.com/search?q=owc",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>no results</p>"),
    },
    Fetch {
        second: 2,
        requested: None,
        url: "https://example.com/old",
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        second: 3,
        requested: None,
        url: "https://shop.example.com/pricing",
        status: Some(503),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        document: None,
    },
    Fetch {
        second: 4,
        requested: None,
        url: "https://shop.example.com/cart",
        status: None,
        flag: Some("network_error"),
        headers: &[],
        redirect: None,
        document: None,
    },
    Fetch {
        second: 5,
        requested: None,
        url: "https://example.org/data.json",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("{\"a\":1}"),
    },
    Fetch {
        second: 6,
        requested: None,
        url: "https://example.com/moved",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>here for now</p>"),
    },
    Fetch {
        second: 7,
        requested: None,
        url: "https://example.com/back",
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        second: 8,
        requested: None,
        url: "https://example.com/",
        status: Some(500),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        document: None,
    },
    Fetch {
        second: 9,
        requested: None,
        url: "https://example.com/moved",
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        document: None,
    },
    Fetch {
        second: 10,
        requested: None,
        url: "https://example.com/back",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>back again</p>"),
    },
    Fetch {
        second: 11,
        requested: None,
        url: "https://example.com/twice",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>first copy</p>"),
    },
    Fetch {
        second: 11,
        requested: None,
        url: "https://example.com/twice",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>second copy</p>"),
    },
    Fetch {
        second: 11,
        requested: None,
        url: "https://example.com/flaky",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<p>flaky</p>"),
    },
    Fetch {
        second: 12,
        requested: None,
        url: "https://example.com/flaky",
        status: Some(500),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        document: None,
    },
    Fetch {
        second: 12,
        requested: None,
        url: "https://example.com/flaky",
        status: Some(503),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        document: None,
    },
    Fetch {
        second: 13,
        requested: None,
        url: "https://example.com/links",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some(
            "<a href='/about#team'>About\n  us</a><a href=https://Shop.Example.com/></a><a href=mailto:a@example.com>mail</a>",
        ),
    },
    Fetch {
        second: 14,
        requested: None,
        url: "https://example.com/sitemap.xml",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some(
            "<urlset xmlns='http://www.sitemaps.org/schemas/sitemap/0.9'><url><loc> https://example.com/links </loc></url></urlset>",
        ),
    },
    Fetch {
        second: 15,
        requested: None,
        url: "https://example.com/outward",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some(
            "<a href=https://example.org/a>a</a><a href=https://example.org/b>b</a><a href=https://other.net/>other</a>",
        ),
    },
    Fetch {
        second: 16,
        requested: None,
        url: "https://example.com/outward",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some(
            "<a href=https://example.org/c>c</a><a href=https://www.example.org/>www</a><a href=/self>self</a><a href=https://[2606:4700::1]/>ip</a>",
        ),
    },
    Fetch {
        second: 17,
        requested: None,
        url: "https://old.example.org/",
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.org/"),
        document: None,
    },
    Fetch {
        second: 18,
        requested: None,
        url: "http://93.184.215.14/",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some(
            "<a href=/again>again</a><a href=http://./>dot</a><a href=https://example.com/>out</a>",
        ),
    },
    Fetch {
        second: 19,
        requested: None,
        url: "https://example.org/nested.json",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("{\"items\":[{\"name\":\"a\",\"val\":null},\"b\"]}"),
    },
    Fetch {
        second: 20,
        requested: None,
        url: "https://example.com/product",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<script type=\"application/json\">{\"price\":42}</script>"),
    },
    Fetch {
        second: 21,
        requested: None,
        url: "https://example.com/table.csv",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("name,note\nalice,\"hello, world\"\nbob,\"a: b\"\n"),
    },
    Fetch {
        second: 22,
        requested: None,
        url: "https://example.com/table.tsv",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("k\tv\n1\t2\n"),
    },
    Fetch {
        second: 23,
        requested: None,
        url: "https://example.com/plain.txt",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("plain text"),
    },
    Fetch {
        second: 24,
        requested: None,
        url: "https://example.com/broken.xml",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<a><b>"),
    },
    Fetch {
        second: 25,
        requested: None,
        url: "https://example.com/product",
        status: Some(202),
        flag: None,
        headers: &[("X-Amzn-Waf-Action", "challenge")],
        redirect: None,
        document: Some("<div id=\"challenge-container\"></div>"),
    },
    Fetch {
        second: 26,
        requested: None,
        url: "https://shop.example.com/pricing",
        status: Some(403),
        flag: Some("http_error"),
        headers: &[("cf-mitigated", "challenge")],
        redirect: None,
        document: Some("<title>Just a moment...</title>"),
    },
];

fn site_of(url: &str) -> &'static str {
    if url.contains("93.184.215.14") {
        "93.184.215.14"
    } else if url.contains("example.org") {
        "example.org"
    } else {
        "example.com"
    }
}

fn record(store: &mut Store, fetch: &Fetch) -> Part {
    let part = Part::whole_site(site_of(fetch.url));
    let at = 1_780_000_000_000_000_000 + fetch.second * 1_000_000_000;
    let mut record = CaptureRecord::new(fetch.url, at, "crawl-1");
    if let Some(requested) = fetch.requested {
        record.requested_url = requested.to_owned();
    }
    record.http_status = fetch.status;
    record.response_time = fetch.status.map(|_| 40 + fetch.second.unsigned_abs());
    record.flag = fetch.flag.map(str::to_owned);
    record.response_headers = fetch
        .headers
        .iter()
        .map(|(name, value)| header(name.as_bytes(), value.as_bytes()))
        .collect();
    record.redirect_url = fetch.redirect.map(str::to_owned);
    if fetch.document.is_some() {
        let (media_type, format) = if fetch.url.ends_with(".json") {
            ("application/json", "json")
        } else if fetch.url.ends_with(".xml") {
            ("application/xml", "xml")
        } else if fetch.url.ends_with(".csv") {
            ("text/csv", "csv")
        } else if fetch.url.ends_with(".tsv") {
            ("text/tab-separated-values", "tsv")
        } else if fetch.url.ends_with(".txt") {
            ("text/plain", "unparsed")
        } else {
            ("text/html", "html")
        };
        record.media_type = Some(media_type.to_owned());
        record.format = Some(format.to_owned());
    }
    let body = fetch.document.map(str::as_bytes);
    store.record_response(&part, record, body, body).unwrap();
    part
}

fn store_with_one_open_capture(dir: &Path) {
    fs::write(dir.join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir).unwrap();
    let mut parts = Vec::new();
    for fetch in FETCHES {
        parts.push(record(&mut store, fetch));
    }
    parts.dedup();
    for part in &parts {
        store.finish_index(part).unwrap();
    }
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir, &program, &AtomicBool::new(false)).unwrap();
    let unsealed = Fetch {
        second: 100,
        requested: None,
        url: "https://example.com/not-sealed-yet",
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        document: Some("<a href=/open>open</a>"),
    };
    record(&mut store, &unsealed);
}

async fn whole(data: &Path, question: &str) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
    let mut answer = ask(
        data,
        question,
        QueryLimits::of_this_machine().unwrap(),
        &Readers::new(),
    )
    .await?;
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch?);
    }
    Ok((answer.columns, rows))
}

fn rendered(question: &str, columns: &[String], rows: &[Vec<Value>]) -> String {
    let mut text = format!("> {question}\n{}\n", columns.join(" | "));
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| match cell {
                Value::Null => "NULL".to_owned(),
                Value::Integer(number) => number.to_string(),
                Value::Float(number) => format!("{number:?}"),
                Value::Boolean(truth) => truth.to_string(),
                Value::Text(text) => format!("{text:?}"),
            })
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
        let (columns, rows) = whole(dir.path(), question).await.unwrap();
        all.push(rendered(question, &columns, &rows));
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
        "SELECT * FROM hosts",
        "SELECT * FROM documents",
        "SELECT * FROM dom",
        "SELECT * FROM links",
        "SELECT * FROM json",
        "SELECT * FROM csv",
    ] {
        let (_, rows) = whole(dir.path(), question).await.unwrap();
        assert!(rows.is_empty(), "{question}");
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
            whole(dir.path(), &statement).await.is_err(),
            "{statement} was not refused"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("outside.csv")).unwrap(),
        "secret\n"
    );
}

#[tokio::test]
async fn the_functions_hosts_is_made_with_are_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    for question in [
        "SELECT site_of('shop.example.com')",
        "SELECT suffix_of('shop.example.com')",
    ] {
        assert!(whole(dir.path(), question).await.is_err(), "{question}");
    }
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
                .is_some_and(|extension| extension == "offsets")
        })
        .unwrap();
    fs::rename(
        &segment,
        parts
            .join("-example.com/-")
            .join(segment.file_name().unwrap()),
    )
    .unwrap();
    let answer = whole(dir.path(), "SELECT url, site FROM captures").await;
    assert!(answer.is_err(), "{answer:?}");
}

#[tokio::test]
async fn a_segment_without_a_complete_rows_folder_is_not_in_rows_tables() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let count = "SELECT (SELECT count(*) FROM documents) AS documents, (SELECT count(*) FROM dom) AS dom, (SELECT count(*) FROM links) AS links, (SELECT count(*) FROM json) AS json, (SELECT count(*) FROM csv) AS csv, (SELECT count(*) FROM captures) AS captures";
    let (_, before) = whole(dir.path(), count).await.unwrap();
    for site in fs::read_dir(dir.path().join("parts")).unwrap() {
        for prefix in fs::read_dir(site.unwrap().path()).unwrap() {
            for entry in fs::read_dir(prefix.unwrap().path()).unwrap() {
                let path = entry.unwrap().path();
                if path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("rows-")
                {
                    fs::remove_file(path.join("links.parquet")).unwrap();
                }
            }
        }
    }
    let (_, after) = whole(dir.path(), count).await.unwrap();
    assert_ne!(before[0][0], Value::Integer(0));
    assert_ne!(before[0][1], Value::Integer(0));
    assert_ne!(before[0][2], Value::Integer(0));
    assert_ne!(before[0][3], Value::Integer(0));
    assert_ne!(before[0][4], Value::Integer(0));
    assert_eq!(after[0][0], Value::Integer(0));
    assert_eq!(after[0][1], Value::Integer(0));
    assert_eq!(after[0][2], Value::Integer(0));
    assert_eq!(after[0][3], Value::Integer(0));
    assert_eq!(after[0][4], Value::Integer(0));
    assert_eq!(after[0][5], before[0][5]);
}

#[tokio::test]
async fn out_of_order_and_repeated_projections_keep_columns_in_requested_order() {
    let dir = tempfile::tempdir().unwrap();
    store_with_one_open_capture(dir.path());
    let (_, natural) = whole(
        dir.path(),
        "SELECT node_index, target_host FROM links ORDER BY node_index, target_host",
    )
    .await
    .unwrap();
    let (_, reordered) = whole(
        dir.path(),
        "SELECT target_host, node_index, target_host AS again FROM links ORDER BY node_index, target_host",
    )
    .await
    .unwrap();
    let expected: Vec<Vec<Value>> = natural
        .into_iter()
        .map(|row| vec![row[1].clone(), row[0].clone(), row[1].clone()])
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(reordered, expected);
}

#[tokio::test]
async fn rows_tables_stream_across_many_segments_and_honor_limit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let part = Part::whole_site("example.com");
    for n in 0..6 {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.csv"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/csv".to_owned());
        record.format = Some("csv".to_owned());
        let body = format!("row{n},\"v, {n}\"\n");
        store
            .record_response(&part, record, Some(body.as_bytes()), Some(body.as_bytes()))
            .unwrap();
        store.finish_index(&part).unwrap();
    }
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir.path(), &program, &AtomicBool::new(false)).unwrap();
    let (_, counted) = whole(dir.path(), "SELECT count(*) FROM csv").await.unwrap();
    assert_eq!(counted, vec![vec![Value::Integer(6)]]);
    let mut folders: Vec<PathBuf> = fs::read_dir(dir.path().join("parts/-example.com/-"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    fs::write(folders[4].join("csv.parquet"), b"damaged").unwrap();
    fs::write(folders[5].join("csv.parquet"), b"damaged").unwrap();
    let (_, limited) = whole(dir.path(), "SELECT cells FROM csv LIMIT 1")
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert!(whole(dir.path(), "SELECT cells FROM csv").await.is_err());
}

#[tokio::test]
async fn documents_decodes_charset_and_skips_segment_when_text_is_not_selected() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let part = Part::whole_site("example.com");
    let mut plain = CaptureRecord::new(
        "https://example.com/cafe.txt",
        1_780_000_000_000_000_000,
        "crawl-1",
    );
    plain.http_status = Some(200);
    plain.media_type = Some("text/plain".to_owned());
    plain.format = Some("unparsed".to_owned());
    plain.response_headers = vec![owc_store::header(
        b"Content-Type",
        b"text/plain; charset=windows-1252",
    )];
    store
        .record_response(&part, plain, Some(b"caf\xE9"), Some(b"caf\xE9"))
        .unwrap();
    let mut broken = CaptureRecord::new(
        "https://example.com/bad.xml",
        1_780_000_000_000_000_001,
        "crawl-1",
    );
    broken.http_status = Some(200);
    broken.media_type = Some("application/xml".to_owned());
    broken.format = Some("xml".to_owned());
    store
        .record_response(&part, broken, Some(b"<a><b>"), Some(b"<a><b>"))
        .unwrap();
    let segment_name = store.finish_index(&part).unwrap().unwrap();
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir.path(), &program, &AtomicBool::new(false)).unwrap();

    let (_, rows) = whole(
        dir.path(),
        "SELECT parse_error, text, text AS again FROM documents ORDER BY text",
    )
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![
                Value::Text("document_malformed".to_owned()),
                Value::Text("<a><b>".to_owned()),
                Value::Text("<a><b>".to_owned()),
            ],
            vec![
                Value::Null,
                Value::Text("café".to_owned()),
                Value::Text("café".to_owned()),
            ],
        ]
    );

    let segment = dir.path().join("parts/-example.com/-").join(segment_name);
    fs::write(&segment, b"damaged").unwrap();

    let (_, counted) = whole(dir.path(), "SELECT count(*) FROM documents")
        .await
        .unwrap();
    assert_eq!(counted, vec![vec![Value::Integer(2)]]);
    let (_, errors) = whole(
        dir.path(),
        "SELECT parse_error FROM documents WHERE parse_error IS NOT NULL",
    )
    .await
    .unwrap();
    assert_eq!(
        errors,
        vec![vec![Value::Text("document_malformed".to_owned())]]
    );
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

fn page_address(number: usize) -> String {
    format!("https://example.com/{number}")
}

fn store_with_pages(dir: &Path, pages: &[String]) {
    fs::write(dir.join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir).unwrap();
    let part = Part::whole_site("example.com");
    for (number, page) in pages.iter().enumerate() {
        let second = i64::try_from(number).unwrap();
        let at = 1_780_000_000_000_000_000 + second * 1_000_000_000;
        let mut record = CaptureRecord::new(&page_address(number), at, "crawl-1");
        record.http_status = Some(200);
        record.media_type = Some("text/html".to_owned());
        record.format = Some("html".to_owned());
        store
            .record_response(&part, record, Some(page.as_bytes()), Some(page.as_bytes()))
            .unwrap();
    }
    store.finish_index(&part).unwrap();
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir, &program, &AtomicBool::new(false)).unwrap();
}

fn parsed_texts(number: usize, page: &str) -> Vec<(Option<String>, String)> {
    let address = Url::parse(&page_address(number)).unwrap();
    let dom = parse(page.as_bytes(), Format::Html, Some("text/html"), &address)
        .unwrap()
        .dom
        .unwrap();
    dom.nodes
        .iter()
        .map(|node| (node.name.clone(), dom.text_of(node.node_index).to_owned()))
        .collect()
}

#[tokio::test]
async fn every_node_has_the_text_the_parser_gave_it() {
    let blocks: String = (0..3000)
        .map(|number| format!("<h2>Café 😀 {number}</h2><p>naïve<span></span>{number} ünï</p>"))
        .collect();
    let pages = vec![blocks, "<p>é</p><b></b>😀".to_owned()];
    let dir = tempfile::tempdir().unwrap();
    store_with_pages(dir.path(), &pages);
    let mut every = Vec::new();
    let mut headings = Vec::new();
    for (number, page) in pages.iter().enumerate() {
        for (node, (name, text)) in parsed_texts(number, page).into_iter().enumerate() {
            let address = Value::Text(page_address(number));
            let node = Value::Integer(i64::try_from(node).unwrap());
            let text = Value::Text(text);
            if name.as_deref() == Some("h2") {
                headings.push(vec![address.clone(), node.clone(), text.clone()]);
            }
            every.push(vec![address, text.clone(), node, text]);
        }
    }
    assert!(every.len() > 2 * 8192);
    let (_, rows) = whole(
        dir.path(),
        "SELECT c.url, d.text, d.node_index, d.text AS again FROM dom d JOIN captures c USING (capture_id) ORDER BY c.url, d.node_index",
    )
    .await
    .unwrap();
    assert!(rows == every, "the text of some node differs");
    let (_, rows) = whole(
        dir.path(),
        "SELECT c.url, d.node_index, d.text FROM dom d JOIN captures c USING (capture_id) WHERE d.name = 'h2' ORDER BY c.url, d.node_index",
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 3000);
    assert!(rows == headings, "the text of some heading differs");
    let (_, rows) = whole(dir.path(), "SELECT count(*) FROM dom").await.unwrap();
    assert_eq!(
        rows,
        [[Value::Integer(i64::try_from(every.len()).unwrap())]]
    );
}

#[tokio::test]
async fn documents_refuses_a_rows_folder_that_does_not_match_its_segment() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let part = Part::whole_site("example.com");
    for (n, body) in [(1, b"first".as_slice()), (2, b"second".as_slice())] {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.txt"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/plain".to_owned());
        record.format = Some("unparsed".to_owned());
        store
            .record_response(&part, record, Some(body), Some(body))
            .unwrap();
        store.finish_index(&part).unwrap();
    }
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir.path(), &program, &AtomicBool::new(false)).unwrap();
    let mut folders: Vec<PathBuf> = fs::read_dir(dir.path().join("parts/-example.com/-"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    fs::copy(
        folders[1].join("documents.parquet"),
        folders[0].join("documents.parquet"),
    )
    .unwrap();
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn documents_stops_before_reading_later_segments_under_limit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("peer.key"), [7u8; 32]).unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let part = Part::whole_site("example.com");
    let mut segments = Vec::new();
    for n in 0..6 {
        let mut record = CaptureRecord::new(
            &format!("https://example.com/{n}.txt"),
            1_780_000_000_000_000_000 + n,
            "crawl-1",
        );
        record.http_status = Some(200);
        record.media_type = Some("text/plain".to_owned());
        record.format = Some("unparsed".to_owned());
        let body = format!("document {n}");
        store
            .record_response(&part, record, Some(body.as_bytes()), Some(body.as_bytes()))
            .unwrap();
        let name = store.finish_index(&part).unwrap().unwrap();
        segments.push(dir.path().join("parts/-example.com/-").join(name));
    }
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir.path(), &program, &AtomicBool::new(false)).unwrap();
    fs::write(&segments[4], b"damaged").unwrap();
    fs::write(&segments[5], b"damaged").unwrap();
    let (_, limited) = whole(dir.path(), "SELECT text FROM documents LIMIT 1")
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert!(
        whole(dir.path(), "SELECT text FROM documents")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_text_of_a_deep_page_comes_in_batches_of_bounded_size() {
    let depth = 400;
    let text = "é".repeat(40_000);
    let page = format!("{}{text}{}", "<div>".repeat(depth), "</div>".repeat(depth));
    let dir = tempfile::tempdir().unwrap();
    store_with_pages(dir.path(), &[page]);
    for question in [
        "SELECT text FROM dom",
        "SELECT text FROM dom WHERE name = 'div'",
    ] {
        let mut answer = ask(
            dir.path(),
            question,
            QueryLimits::of_this_machine().unwrap(),
            &Readers::new(),
        )
        .await
        .unwrap();
        let mut whole_text = 0;
        while let Some(batch) = answer.next_rows().await {
            let mut bytes = 0;
            for row in batch.unwrap() {
                if let [Value::Text(row)] = row.as_slice() {
                    bytes += row.len();
                }
            }
            assert!(bytes <= 4 << 20, "{question}: {bytes} bytes in one batch");
            whole_text += bytes;
        }
        assert!(whole_text >= depth * text.len(), "{question}");
    }
}
