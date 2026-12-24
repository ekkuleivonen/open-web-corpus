#[path = "../../test_peer.rs"]
mod test_peer;

#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::sync::atomic::AtomicBool;

use hyper_util::rt::TokioIo;
use owc_parse::Format;
use owc_query::distributed::{self, BoxCloneSyncChannel, MAX_MESSAGE, question_with_views};
use owc_query::views::FleetView;
use owc_query::{Answer, QueryLimits, Value, ask_snapshot_with_views};
use owc_store::{
    CaptureRecord, Readers, RowsFormat, RowsPolicy, RowsTable, Segment, SegmentFiles, Store,
    build_missing_rows, build_missing_rows_with, snapshot,
};
use tokio::time::Instant;
use tonic::transport::{Endpoint, Server};

struct Indexer {
    _dir: tempfile::TempDir,
    files: Vec<SegmentFiles>,
}

fn indexer(site: &str, compacted: bool, pages: &[(&str, &[u8])]) -> Indexer {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key(site);
    for (at, (url, body)) in pages.iter().enumerate() {
        let mut record = CaptureRecord::new(url, 1_780_000_000_000_000_000 + at as i64, "css");
        record.http_status = Some(200);
        record.format = Some("html".into());
        store
            .record_response(&segment, record, Some(body), Some(body))
            .unwrap();
    }
    store.finish_index(&segment).unwrap();
    build_missing_rows(dir.path(), &AtomicBool::new(false)).unwrap();
    if compacted {
        let policy = RowsPolicy {
            stream_bytes: 1,
            ..RowsPolicy::default()
        };
        build_missing_rows_with(dir.path(), policy, &AtomicBool::new(false)).unwrap();
    }
    let files = snapshot(dir.path()).unwrap();
    let dom = files
        .iter()
        .flat_map(|segment| segment.ranges.iter().flatten());
    let dom: Vec<_> = dom.filter(|file| file.table == RowsTable::Dom).collect();
    assert_eq!(dom.len(), 1);
    assert_eq!(dom[0].format == RowsFormat::Parquet, compacted);
    Indexer { _dir: dir, files }
}

async fn rows(mut answer: Answer) -> Result<Vec<Vec<Value>>, String> {
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch?);
    }
    rows.sort_by_cached_key(|row| format!("{row:?}"));
    Ok(rows)
}

async fn alone(
    indexers: &[Indexer],
    sql: &str,
    views: &[FleetView],
) -> Result<Vec<Vec<Value>>, String> {
    let limits = QueryLimits::of_this_machine().unwrap();
    let files = indexers.iter().flat_map(|one| one.files.clone()).collect();
    let deadline = Instant::now() + limits.time;
    let guard = Readers::new().enter();
    rows(ask_snapshot_with_views(files, sql, limits, deadline, guard, views).await?).await
}

async fn split(
    indexers: &[Indexer],
    sql: &str,
    views: &[FleetView],
) -> Result<Vec<Vec<Value>>, String> {
    let limits = QueryLimits::of_this_machine().unwrap();
    let question = question_with_views(sql, limits, views)
        .await?
        .distribute()?;
    let guard = Readers::new().enter();
    let mut remotes = Vec::new();
    for (at, one) in indexers.iter().enumerate() {
        let holder = distributed::holder(
            &question.fragments,
            one.files.clone(),
            limits,
            &guard,
            MAX_MESSAGE,
        )
        .await?;
        let (client, server) = tokio::io::duplex(1 << 20);
        let service = holder.worker.into_worker_server();
        tokio::spawn(
            Server::builder()
                .add_service(service.max_encoding_message_size(MAX_MESSAGE))
                .serve_with_incoming(futures::stream::iter([Ok::<_, std::io::Error>(server)])),
        );
        let mut client = Some(client);
        let channel = Endpoint::from_static("http://indexer").connect_with_connector_lazy(
            tower::service_fn(move |_| {
                let client = client.take().map(TokioIo::new);
                async { client.ok_or_else(|| std::io::Error::other("connected twice")) }
            }),
        );
        let url = format!("http://indexer-{at}").parse().unwrap();
        remotes.push((url, BoxCloneSyncChannel::new(channel)));
    }
    let deadline = Instant::now() + limits.time;
    rows(
        question
            .execute(remotes, None, limits, deadline, guard)
            .await?,
    )
    .await
}

fn view(name: &str, sql: &str) -> FleetView {
    FleetView {
        name: name.into(),
        sql: sql.into(),
        description: String::new(),
        column_descriptions: Default::default(),
    }
}

const PAGE: &str = "<!doctype html><title>t</title><body class='a b' ID=top>
<h1>one</h1> text <h2 id=first>two</h2><!-- note --><h2 data-Kind='X y'>three</h2>
<ul><li>1<li class=on>2<li><a href='https://example.org/'>3</a></ul>
<p></p><p> </p><p><!-- empty --></p>
<input TYPE=Text>
<svg><linearGradient id=g /></svg>
<template><h2 id=hidden>four</h2></template>
<div><p><em>deep</em></p></div>";

async fn matched(indexer: &Indexer, selector: &str) -> usize {
    let sql = format!("SELECT node_index FROM dom WHERE css('{selector}')");
    alone(std::slice::from_ref(indexer), &sql, &[])
        .await
        .unwrap()
        .len()
}

#[tokio::test]
async fn a_selector_picks_what_a_browser_would() {
    let page = indexer(
        "example.com",
        false,
        &[("https://example.com/", PAGE.as_bytes())],
    );
    for (selector, expected) in [
        ("h2", 2),
        ("H2", 2),
        ("h1 + h2", 1),
        ("h1 ~ h2", 2),
        ("body > h2", 2),
        ("html > h2", 0),
        ("div em", 1),
        (".a.b", 1),
        (".A", 0),
        ("#top", 1),
        ("[data-kind]", 1),
        ("[data-kind~=y]", 1),
        ("[data-kind=x i]", 0),
        ("[data-kind^=x i]", 1),
        ("[type=text]", 1),
        ("linearGradient", 1),
        ("li:first-child", 1),
        ("li:nth-child(odd)", 2),
        ("li:nth-last-child(1 of :not(.on))", 1),
        ("li:has(> a[href])", 1),
        ("li:not(.on)", 2),
        ("p:empty", 2),
        (":root", 1),
        ("title, h1", 2),
        ("template", 1),
        ("#hidden", 0),
        ("template *", 0),
        ("nav", 0),
    ] {
        assert_eq!(matched(&page, selector).await, expected, "{selector}");
    }
}

#[tokio::test]
async fn small_pages_are_matched_around_a_large_one_that_is_only_partly_read() {
    let list = |items: usize| format!("<ul>{}</ul>", "<li>x</li>".repeat(items));
    let (small, large) = (list(3), list(100_000));
    let pages = [
        ("https://example.com/1", small.as_bytes()),
        ("https://example.com/2", large.as_bytes()),
        ("https://example.com/3", small.as_bytes()),
    ];
    let one = [indexer("example.com", true, &pages)];
    let ids = "SELECT capture_id FROM captures WHERE path <> '/2'";
    let ids: Vec<String> = alone(&one, ids, &[])
        .await
        .unwrap()
        .into_iter()
        .map(|row| match &row[..] {
            [Value::Text(id)] => format!("'{id}'"),
            other => panic!("{other:?}"),
        })
        .collect();
    let sql = format!(
        "SELECT count(*) FROM dom WHERE capture_id IN ({}) AND css('li:last-child')",
        ids.join(", ")
    );
    assert_eq!(alone(&one, &sql, &[]).await.unwrap(), [[Value::Integer(2)]]);
    assert_eq!(matched(&one[0], "li:last-child").await, 3);
}

#[tokio::test]
async fn laptops_are_read_beside_their_prices() {
    let page = saved_responses::saved_responses()
        .iter()
        .find(|page| page.url.starts_with("https://kakaku.com/pc/note-pc/"))
        .unwrap();
    let shop = [indexer("kakaku.com", false, &[(&page.url, &page.body)])];
    let sql = "SELECT n.text AS laptop, p.text AS price
        FROM dom n
        JOIN dom p ON p.capture_id = n.capture_id
                  AND p.attributes['href'] = n.attributes['href']
        JOIN pages g ON g.capture_id = n.capture_id
        WHERE g.site = 'kakaku.com'
          AND css(n.node_index, 'a.ckitanker')
          AND css(p.node_index, '.pryen a')";
    let laptops = split(&shop, sql, &[]).await.unwrap();
    assert_eq!(laptops, alone(&shop, sql, &[]).await.unwrap());
    assert_eq!(laptops.len(), 40);
    for laptop in laptops {
        let [Value::Text(name), Value::Text(price)] = &laptop[..] else {
            panic!("{laptop:?}")
        };
        assert!(!name.is_empty() && price.starts_with('¥'), "{laptop:?}");
    }
}

fn without_css(sql: &str) -> String {
    let mut plain = sql.replace("css('h2')", "(kind = 'element' AND name = 'h2')");
    for table in ["d", "n", "p", "x"] {
        for name in ["h2", "a", "title"] {
            plain = plain.replace(
                &format!("css({table}.node_index, '{name}')"),
                &format!("({table}.kind = 'element' AND {table}.name = '{name}')"),
            );
        }
    }
    plain
}

const LINKS_IN_HEADINGS: &str = "SELECT l.target_url FROM (
    SELECT DISTINCT a.capture_id, a.node_index
    FROM dom h JOIN dom a ON a.capture_id = h.capture_id
        AND a.node_index > h.node_index AND a.node_index <= h.subtree_end_index
    WHERE h.name = 'h2' AND a.name = 'a'
) q JOIN links l ON l.capture_id = q.capture_id AND l.node_index = q.node_index";

const SHAPES: &[(&str, Option<&str>)] = &[
    (
        "SELECT capture_id, node_index, text FROM dom WHERE css('h2')",
        None,
    ),
    (
        "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE p.site = 'example.com' AND css(d.node_index, 'h2')",
        None,
    ),
    (
        "SELECT l.target_url FROM dom JOIN links l ON l.capture_id = dom.capture_id AND l.node_index = dom.node_index WHERE css('h2 a')",
        Some(LINKS_IN_HEADINGS),
    ),
    (
        "SELECT capture_id, node_index FROM dom d WHERE d.kind = 'element' AND NOT css(d.node_index, 'a')",
        None,
    ),
    (
        "SELECT capture_id, node_index FROM dom d WHERE css(d.node_index, 'h2') OR d.name = 'title'",
        None,
    ),
    (
        "SELECT c.url, d.node_index FROM dom d JOIN captures c USING (capture_id) WHERE d.kind = 'element' AND (css(d.node_index, 'h2') OR (c.path = '/' AND d.name = 'p'))",
        None,
    ),
    (
        "SELECT n.capture_id, n.node_index, p.node_index, p.text FROM dom n JOIN dom p ON p.capture_id = n.capture_id AND p.node_index BETWEEN n.node_index AND n.subtree_end_index WHERE css(n.node_index, 'h2') AND css(p.node_index, 'a')",
        None,
    ),
    (
        "SELECT n.capture_id, n.node_index, p.text FROM dom n LEFT JOIN dom p ON p.capture_id = n.capture_id AND p.node_index BETWEEN n.node_index AND n.subtree_end_index AND css(p.node_index, 'a') WHERE css(n.node_index, 'h2')",
        None,
    ),
    (
        "SELECT n.capture_id, n.node_index FROM dom n LEFT JOIN dom p ON p.capture_id = n.capture_id AND p.node_index BETWEEN n.node_index AND n.subtree_end_index AND css(p.node_index, 'a') WHERE css(n.node_index, 'h2') AND p.node_index IS NULL",
        None,
    ),
    (
        "SELECT c.url FROM captures c WHERE NOT EXISTS (SELECT 1 FROM dom d WHERE d.capture_id = c.capture_id AND css(d.node_index, 'h2'))",
        None,
    ),
    (
        "SELECT url FROM pages WHERE capture_id IN (SELECT capture_id FROM dom d WHERE css(d.node_index, 'h2'))",
        None,
    ),
    (
        "WITH x AS (SELECT * FROM dom WHERE kind = 'element') SELECT x.capture_id, x.node_index FROM x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT d.capture_id, count(*) FROM dom d WHERE css(d.node_index, 'h2') GROUP BY d.capture_id",
        None,
    ),
    (
        "SELECT count(*) FILTER (WHERE css(d.node_index, 'h2')), count(*) FROM dom d",
        None,
    ),
    (
        "SELECT d.capture_id, d.node_index, css(d.node_index, 'h2') AS hit FROM dom d WHERE d.kind = 'element'",
        None,
    ),
    (
        "SELECT CASE WHEN css(d.node_index, 'h2') THEN 'h2' WHEN css(d.node_index, 'a') THEN 'a' ELSE '-' END AS k, count(*) FROM dom d GROUP BY k",
        None,
    ),
    (
        "SELECT css(d.node_index, 'h2') AS hit, count(*) FROM dom d WHERE d.kind = 'element' GROUP BY hit",
        None,
    ),
    (
        "SELECT d.capture_id, d.node_index FROM dom d WHERE d.kind = 'element' ORDER BY css(d.node_index, 'h2') DESC, d.capture_id, d.node_index LIMIT 20",
        None,
    ),
    (
        "SELECT * FROM (SELECT d.capture_id, d.node_index, row_number() OVER (PARTITION BY d.capture_id ORDER BY d.node_index) AS r FROM dom d WHERE css(d.node_index, 'h2')) WHERE r = 1",
        None,
    ),
    (
        "SELECT x.node_index FROM (SELECT * FROM dom ORDER BY capture_id, node_index LIMIT 5000) x WHERE css(x.node_index, 'a')",
        None,
    ),
    (
        "SELECT x.capture_id, x.node_index FROM (SELECT *, row_number() OVER (PARTITION BY capture_id ORDER BY node_index) AS r FROM dom) x WHERE r < 500 AND css(x.node_index, 'a')",
        None,
    ),
    (
        "SELECT node_index FROM dom d WHERE css(d.node_index, 'h2') UNION ALL SELECT node_index FROM dom d WHERE css(d.node_index, 'title')",
        None,
    ),
    (
        "SELECT d.capture_id FROM dom d GROUP BY d.capture_id HAVING bool_or(css(d.node_index, 'h2'))",
        None,
    ),
    ("SELECT capture_id, text FROM views.headings", None),
    (
        "SELECT x.text FROM views.nodes x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT text FROM views.texts WHERE css('h2')",
        Some("SELECT text FROM dom WHERE depth < 9 AND kind = 'element' AND name = 'h2'"),
    ),
    (
        "SELECT count(*) FROM views.headings x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT d.node_index FROM dom d WHERE EXISTS (SELECT 1 FROM captures c WHERE c.capture_id = d.capture_id AND css(d.node_index, 'h2'))",
        None,
    ),
    (
        "SELECT x.node_index FROM (SELECT capture_id, node_index, kind, name FROM dom GROUP BY capture_id, node_index, kind, name) x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT x.node_index FROM (SELECT DISTINCT capture_id, node_index, kind, name FROM dom) x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT x.node_index FROM (SELECT * FROM dom WHERE depth < 5 UNION ALL SELECT * FROM dom WHERE depth > 5) x WHERE css(x.node_index, 'h2')",
        None,
    ),
    (
        "SELECT target_url FROM links WHERE css('h2 a')",
        Some(LINKS_IN_HEADINGS),
    ),
    (
        "SELECT p.url, l.target_url FROM links l JOIN pages p USING (capture_id) WHERE NOT css(l.node_index, 'a')",
        Some(
            "SELECT p.url, l.target_url FROM links l JOIN pages p USING (capture_id) JOIN dom d ON d.capture_id = l.capture_id AND d.node_index = l.node_index WHERE d.name <> 'a'",
        ),
    ),
    (
        "SELECT count(*) FROM links l JOIN dom d ON d.capture_id = l.capture_id WHERE css(d.node_index, 'title') AND css(l.node_index, 'a')",
        Some(
            "SELECT count(*) FROM links l JOIN dom d ON d.capture_id = l.capture_id JOIN dom x ON x.capture_id = l.capture_id AND x.node_index = l.node_index WHERE d.kind = 'element' AND d.name = 'title' AND x.name = 'a'",
        ),
    ),
    (
        "SELECT capture_id, node_index, css('h2') AS hit FROM (SELECT capture_id, node_index, count(*) AS n FROM dom WHERE kind = 'element' GROUP BY capture_id, node_index)",
        Some("SELECT capture_id, node_index, name = 'h2' AS hit FROM dom WHERE kind = 'element'"),
    ),
    (
        "SELECT css(p.node_index, 'a') AS hit, count(*) FROM captures c LEFT JOIN (SELECT DISTINCT capture_id, node_index, kind, name FROM dom WHERE name = 'h2') p ON p.capture_id = c.capture_id GROUP BY hit",
        None,
    ),
    (
        "SELECT d.node_index FROM dom d WHERE css(d.node_index + 1, 'h2')",
        Some(
            "SELECT d.node_index FROM dom d JOIN dom n ON n.capture_id = d.capture_id AND n.node_index = d.node_index + 1 WHERE n.kind = 'element' AND n.name = 'h2'",
        ),
    ),
    (
        "SELECT c.url, t.text FROM captures c JOIN LATERAL (SELECT d.text FROM dom d WHERE d.capture_id = c.capture_id AND css(d.node_index, 'title')) t ON true",
        Some(
            "SELECT c.url, d.text FROM captures c JOIN dom d USING (capture_id) WHERE d.kind = 'element' AND d.name = 'title'",
        ),
    ),
    (
        "WITH RECURSIVE up AS (SELECT capture_id, node_index, parent_index, kind, name FROM dom d WHERE css(d.node_index, 'title') UNION ALL SELECT p.capture_id, p.node_index, p.parent_index, p.kind, p.name FROM up JOIN dom p ON p.capture_id = up.capture_id AND p.node_index = up.parent_index) SELECT d.capture_id, d.node_index FROM up d WHERE NOT css(d.node_index, 'title')",
        Some(
            "WITH RECURSIVE up AS (SELECT capture_id, node_index, parent_index, kind, name FROM dom WHERE kind = 'element' AND name = 'title' UNION ALL SELECT p.capture_id, p.node_index, p.parent_index, p.kind, p.name FROM up JOIN dom p ON p.capture_id = up.capture_id AND p.node_index = up.parent_index) SELECT capture_id, node_index FROM up WHERE NOT (kind = 'element' AND name = 'title')",
        ),
    ),
    (
        "SELECT s.sel, d.capture_id, d.node_index FROM dom d CROSS JOIN (VALUES ('h2'), ('title')) s(sel) WHERE css(d.node_index, s.sel)",
        Some(
            "SELECT s.sel, d.capture_id, d.node_index FROM dom d CROSS JOIN (VALUES ('h2'), ('title')) s(sel) WHERE d.kind = 'element' AND d.name = s.sel",
        ),
    ),
    (
        "SELECT c.url, d.node_index FROM dom d JOIN captures c USING (capture_id) JOIN (VALUES ('/', 'h2'), ('/news', 'title')) s(path, sel) ON s.path = c.path WHERE css(d.node_index, s.sel)",
        Some(
            "SELECT c.url, d.node_index FROM dom d JOIN captures c USING (capture_id) JOIN (VALUES ('/', 'h2'), ('/news', 'title')) s(path, sel) ON s.path = c.path WHERE d.kind = 'element' AND d.name = s.sel",
        ),
    ),
    (
        "SELECT s.sel, count(d.node_index) FROM (VALUES ('h2'), ('zzz')) s(sel) LEFT JOIN dom d ON css(d.node_index, s.sel) GROUP BY s.sel",
        Some(
            "SELECT s.sel, count(d.node_index) FROM (VALUES ('h2'), ('zzz')) s(sel) LEFT JOIN dom d ON d.kind = 'element' AND d.name = s.sel GROUP BY s.sel",
        ),
    ),
    (
        "SELECT s.sel, d.node_index FROM (VALUES ('h2'), ('zzz')) s(sel) JOIN dom d ON css(d.node_index, s.sel)",
        Some(
            "SELECT s.sel, d.node_index FROM (VALUES ('h2'), ('zzz')) s(sel) JOIN dom d ON d.kind = 'element' AND d.name = s.sel",
        ),
    ),
    (
        "SELECT d.node_index FROM dom d WHERE css(d.node_index, CASE WHEN d.depth < 9 THEN 'h2' ELSE 'title' END)",
        Some(
            "SELECT node_index FROM dom WHERE kind = 'element' AND name = CASE WHEN depth < 9 THEN 'h2' ELSE 'title' END",
        ),
    ),
    (
        "SELECT s.sel, count(*) FILTER (WHERE css(d.node_index, s.sel)), count(*) FILTER (WHERE NOT css(d.node_index, s.sel)) FROM dom d CROSS JOIN (VALUES ('h2'), ('title')) s(sel) WHERE d.kind = 'element' GROUP BY s.sel",
        Some(
            "SELECT s.sel, count(*) FILTER (WHERE d.name = s.sel), count(*) FILTER (WHERE d.name <> s.sel) FROM dom d CROSS JOIN (VALUES ('h2'), ('title')) s(sel) WHERE d.kind = 'element' GROUP BY s.sel",
        ),
    ),
    (
        "SELECT css(d.node_index, s.sel) AS hit, count(*) FROM dom d CROSS JOIN (VALUES ('h2'), (NULL)) s(sel) WHERE d.kind = 'element' GROUP BY hit",
        Some(
            "SELECT d.name = s.sel AS hit, count(*) FROM dom d CROSS JOIN (VALUES ('h2'), (NULL)) s(sel) WHERE d.kind = 'element' GROUP BY hit",
        ),
    ),
    (
        "SELECT l.target_url FROM links l CROSS JOIN (VALUES ('h2 a')) s(sel) WHERE css(l.node_index, s.sel)",
        Some(LINKS_IN_HEADINGS),
    ),
    (
        "SELECT s.sel, (SELECT count(*) FROM dom d WHERE css(d.node_index, s.sel)) AS n FROM (VALUES ('h2'), ('zzz')) s(sel)",
        Some(
            "SELECT s.sel, (SELECT count(*) FROM dom d WHERE d.kind = 'element' AND d.name = s.sel) AS n FROM (VALUES ('h2'), ('zzz')) s(sel)",
        ),
    ),
    (
        "SELECT s.sel FROM (VALUES ('h2'), ('zzz')) s(sel) WHERE NOT EXISTS (SELECT 1 FROM dom d WHERE css(d.node_index, s.sel))",
        Some(
            "SELECT s.sel FROM (VALUES ('h2'), ('zzz')) s(sel) WHERE NOT EXISTS (SELECT 1 FROM dom d WHERE d.kind = 'element' AND d.name = s.sel)",
        ),
    ),
    (
        "SELECT s.sel FROM (VALUES ('h2'), ('zzz')) s(sel) WHERE EXISTS (SELECT 1 FROM dom d WHERE css(d.node_index, s.sel) OR d.name = 'qqq')",
        Some(
            "SELECT s.sel FROM (VALUES ('h2'), ('zzz')) s(sel) WHERE EXISTS (SELECT 1 FROM dom d WHERE (d.kind = 'element' AND d.name = s.sel) OR d.name = 'qqq')",
        ),
    ),
    (
        "SELECT d.node_index FROM dom d WHERE EXISTS (SELECT 1 FROM (VALUES ('h2'), ('title')) s(sel) WHERE css(d.node_index, s.sel))",
        Some(
            "SELECT d.node_index FROM dom d WHERE EXISTS (SELECT 1 FROM (VALUES ('h2'), ('title')) s(sel) WHERE d.kind = 'element' AND d.name = s.sel)",
        ),
    ),
    (
        "SELECT count(*) FROM (VALUES ('h')) s(a) LEFT JOIN (SELECT d.*, '2' AS b FROM dom d) d ON css(d.node_index, s.a || d.b)",
        Some(
            "SELECT count(*) FROM (VALUES ('h')) s(a) LEFT JOIN (SELECT d.*, '2' AS b FROM dom d) d ON d.kind = 'element' AND d.name = s.a || d.b",
        ),
    ),
    (
        "SELECT count(*) FROM dom d JOIN (SELECT DISTINCT name AS sel FROM dom WHERE name IN ('h2', 'title')) s ON css(d.node_index, s.sel)",
        Some("SELECT count(*) FROM dom WHERE kind = 'element' AND name IN ('h2', 'title')"),
    ),
    (
        "SELECT (SELECT count(*) FROM dom d WHERE css(d.node_index, s.sel)) AS n FROM (SELECT DISTINCT name AS sel FROM dom WHERE name IN ('h2', 'title')) s",
        Some(
            "SELECT count(*) AS n FROM dom WHERE kind = 'element' AND name IN ('h2', 'title') GROUP BY name",
        ),
    ),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_shape_of_question_agrees_with_plain_sql_alone_and_split_between_indexers() {
    let saved: Vec<_> = saved_responses::saved_responses()
        .iter()
        .filter(|page| {
            page.is_text()
                && page.format() == Format::Html
                && page.body.len() < 60_000
                && !String::from_utf8_lossy(&page.body).contains("<template")
        })
        .collect();
    let pages: Vec<(&str, &[u8])> = saved
        .iter()
        .map(|page| (page.url.as_str(), page.body.as_slice()))
        .collect();
    assert!(pages.len() > 20, "{} pages", pages.len());
    let (one, two) = pages.split_at(pages.len() / 2);
    let indexers = [
        indexer("example.com", true, one),
        indexer("example.org", false, two),
    ];
    let views = [
        view(
            "headings",
            "SELECT capture_id, node_index, kind, name, text FROM dom WHERE css('h2')",
        ),
        view(
            "nodes",
            "SELECT capture_id, node_index, kind, name, text FROM dom",
        ),
        view("texts", "SELECT capture_id, text FROM dom WHERE depth < 9"),
    ];
    let plain_views = views.clone().map(|view| FleetView {
        sql: without_css(&view.sql),
        ..view
    });
    let mut wrong = Vec::new();
    for (sql, plain) in SHAPES {
        let plain = plain.map_or_else(|| without_css(sql), str::to_owned);
        assert!(*sql != plain || sql.contains("views.headings"), "{sql}");
        let expected = alone(&indexers, &plain, &plain_views).await.unwrap();
        assert!(!expected.is_empty(), "nothing to compare: {sql}");
        for (how, answer) in [
            ("alone", alone(&indexers, sql, &views).await),
            ("split", split(&indexers, sql, &views).await),
        ] {
            match answer {
                Ok(rows) if rows == expected => {}
                Ok(rows) => wrong.push(format!(
                    "{how}: {} rows, not {}: {sql}",
                    rows.len(),
                    expected.len()
                )),
                Err(error) => wrong.push(format!("{how}: {error}: {sql}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn a_question_css_cannot_answer_says_why() {
    let page = [indexer(
        "example.com",
        false,
        &[("https://example.com/", PAGE.as_bytes())],
    )];
    for (sql, expected) in [
        (
            "SELECT 1 FROM dom WHERE css('a:hover')",
            "'a:hover': saved pages have no such state",
        ),
        (
            "SELECT 1 FROM dom WHERE css('h2 >')",
            "ends where another part is expected",
        ),
        ("SELECT 1 FROM dom WHERE css('')", "is empty"),
        ("SELECT 1 FROM dom WHERE css('h2[')", "not valid CSS"),
        ("SELECT 1 FROM dom WHERE css('svg|a')", "namespace prefix"),
        ("SELECT 1 FROM dom WHERE css()", "css"),
        (
            "SELECT 1 FROM dom n JOIN dom p USING (capture_id) WHERE css('h2')",
            "name one, as in css(d.node_index, 'h2')",
        ),
        ("SELECT url FROM pages WHERE css('h2')", "do not have both"),
        (
            "SELECT 1 FROM dom CROSS JOIN (VALUES ('h2'), ('a:hover')) s(sel) WHERE css(s.sel)",
            "'a:hover': saved pages have no such state",
        ),
        (
            "SELECT 1 FROM dom d WHERE css(d.node_index, '.x' || CAST(floor(random() * 1000000) AS bigint))",
            "give css selectors that stay the same",
        ),
        (
            "SELECT 1 FROM (SELECT name, count(*) FROM dom GROUP BY name) WHERE css('h2')",
            "do not have both",
        ),
    ] {
        for answer in [alone(&page, sql, &[]).await, split(&page, sql, &[]).await] {
            let error = answer.unwrap_err();
            assert!(error.contains(expected), "{sql}: {error}");
        }
    }
}
