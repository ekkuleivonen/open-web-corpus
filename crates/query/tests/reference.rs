mod fixture;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use owc_address::{site as site_of_host, suffix as suffix_of_host};
use owc_parse::{Format, characters, parse};
use owc_query::{QueryLimits, Value, ask};
use owc_store::{
    CaptureRecord, Readers, RowsBuilder, Segment, Store, build_missing_rows, first_header, header,
    snapshot,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, params};
use url::Url;

const EPOCH_SECONDS: i64 = 1_780_000_000;
const NANOS_PER_SECOND: i64 = 1_000_000_000;

struct Fetch {
    second: i64,
    nanos: i64,
    crawl: &'static str,
    url: &'static str,
    requested: Option<&'static str>,
    status: Option<u16>,
    flag: Option<&'static str>,
    headers: &'static [(&'static str, &'static str)],
    redirect: Option<&'static str>,
    media_type: Option<&'static str>,
    format: Option<&'static str>,
    document: Option<&'static [u8]>,
}

const SEALED_BATCH_ONE: &[Fetch] = &[
    Fetch {
        second: 0,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<html><body><nav><a href=\"/about#team\">About\n  us</a><a href=\"https://blog.example.com/post\">Blog</a></nav><main><h1>Example</h1><h2>Caf\xc3\xa9 \xf0\x9f\x98\x80</h2><p>na\xc3\xafve<b>bold</b>tail</p></main><!-- note --></body></html>",
        ),
    },
    Fetch {
        second: 1,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/search?q=owc&page=1",
        requested: Some("https://EXAMPLE.com:443/search?q=owc&page=1"),
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<h1>Search</h1><p>no results</p>"),
    },
    Fetch {
        second: 2,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/old",
        requested: None,
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 3,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://shop.example.com/pricing",
        requested: None,
        status: Some(503),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 4,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://shop.example.com/cart",
        requested: None,
        status: None,
        flag: Some("network_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 5,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.org/data.json",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("application/json"),
        format: Some("json"),
        document: Some(b"{\"a\":1,\"active\":true}"),
    },
    Fetch {
        second: 6,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/moved",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>here for now</p><a href=\"https://example.org/stale\">stale</a>"),
    },
    Fetch {
        second: 7,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/back",
        requested: None,
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 8,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/",
        requested: None,
        status: Some(500),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 9,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/moved",
        requested: None,
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.com/"),
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 10,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/back",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<h2>Back</h2><p>back again</p>"),
    },
    Fetch {
        second: 11,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/twice",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>first copy</p>"),
    },
    Fetch {
        second: 11,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/twice",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>second copy</p>"),
    },
    Fetch {
        second: 12,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/flaky",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>flaky</p>"),
    },
    Fetch {
        second: 13,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/flaky",
        requested: None,
        status: Some(500),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 13,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/flaky",
        requested: None,
        status: Some(503),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
];

const SEALED_BATCH_TWO: &[Fetch] = &[
    Fetch {
        second: 14,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/links",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<nav><a href=\"/about#team\">About\n  us</a><a href=\"https://Shop.Example.com/\"></a><a href=\"mailto:a@example.com\">mail</a></nav>",
        ),
    },
    Fetch {
        second: 15,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/sitemap.xml",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("application/xml"),
        format: Some("xml"),
        document: Some(
            b"<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc> https://example.com/links </loc></url></urlset>",
        ),
    },
    Fetch {
        second: 16,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://example.com/outward",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<a href=\"https://example.org/a\">a</a><a href=\"https://example.org/b\">b</a><a href=\"https://other.net/\">other</a>",
        ),
    },
    Fetch {
        second: 17,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/outward",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<a href=\"https://example.org/c\">c</a><a href=\"https://www.example.org/\">www</a><a href=\"/self\">self</a><a href=\"https://[2606:4700::1]/\">ip</a>",
        ),
    },
    Fetch {
        second: 18,
        nanos: 0,
        crawl: "crawl-1",
        url: "https://old.example.org/",
        requested: None,
        status: Some(301),
        flag: None,
        headers: &[],
        redirect: Some("https://example.org/"),
        media_type: None,
        format: None,
        document: None,
    },
    Fetch {
        second: 19,
        nanos: 0,
        crawl: "crawl-1",
        url: "http://93.184.215.14/",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<a href=\"/again\">again</a><a href=\"http://./\">dot</a><a href=\"https://example.com/\">out</a>",
        ),
    },
    Fetch {
        second: 20,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.org/nested.json",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("application/json"),
        format: Some("json"),
        document: Some(b"{\"items\":[{\"name\":\"a\",\"val\":null},\"b\"],\"matrix\":[[1,2],[3,4]],\"count\":2}"),
    },
    Fetch {
        second: 21,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/product",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<h2>Widget</h2><script type=\"application/json\">{\"offers\":{\"price\":42},\"tags\":[\"sale\",\"new\"]}</script><script type=\"application/json\">{\"sku\":\"W-1\"}</script>",
        ),
    },
    Fetch {
        second: 22,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/table.csv",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/csv"),
        format: Some("csv"),
        document: Some(b"name,note\nalice,\"hello, world\"\nbob,\"a: b\"\n"),
    },
    Fetch {
        second: 23,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/table.tsv",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/tab-separated-values"),
        format: Some("tsv"),
        document: Some(b"k\tv\n1\t2\n"),
    },
    Fetch {
        second: 24,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/cafe.txt",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[("Content-Type", "text/plain; charset=windows-1252")],
        redirect: None,
        media_type: Some("text/plain"),
        format: Some("unparsed"),
        document: Some(b"caf\xe9"),
    },
    Fetch {
        second: 25,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/broken.xml",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("application/xml"),
        format: Some("xml"),
        document: Some(b"<a><b>"),
    },
    Fetch {
        second: 26,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/product",
        requested: None,
        status: Some(202),
        flag: None,
        headers: &[("X-Amzn-Waf-Action", "challenge")],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<div id=\"challenge-container\"></div>"),
    },
    Fetch {
        second: 27,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://shop.example.com/pricing",
        requested: None,
        status: Some(403),
        flag: Some("http_error"),
        headers: &[("cf-mitigated", "challenge")],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<title>Just a moment...</title>"),
    },
    Fetch {
        second: 28,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://news.bbc.co.uk/world",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<h2>World</h2><a href=\"https://bbc.co.uk/home\">Home</a><a href=\"https://example.com/product#specs\">Widget</a>",
        ),
    },
    Fetch {
        second: 29,
        nanos: 250_000_000,
        crawl: "crawl-2",
        url: "https://bbc.co.uk/home",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<h1>BBC</h1>"),
    },
    Fetch {
        second: 30,
        nanos: 125_456_000,
        crawl: "crawl-2",
        url: "https://blog.example.com/post",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<h2>Post</h2><a href=\"https://news.bbc.co.uk/world\">News</a><a href=\"https://example.com/\">Main</a>",
        ),
    },
    Fetch {
        second: 31,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://blog.example.com/protected",
        requested: None,
        status: Some(403),
        flag: None,
        headers: &[("x-datadome", "protected")],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>blocked</p>"),
    },
    Fetch {
        second: 32,
        nanos: 500_000_003,
        crawl: "crawl-2",
        url: "https://example.com/subsecond",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>earlier nano</p>"),
    },
    Fetch {
        second: 32,
        nanos: 500_000_011,
        crawl: "crawl-2",
        url: "https://example.com/subsecond",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(b"<p>later nano</p>"),
    },
    Fetch {
        second: 32,
        nanos: 500_000_015,
        crawl: "crawl-2",
        url: "https://example.com/subsecond",
        requested: None,
        status: Some(502),
        flag: Some("http_error"),
        headers: &[],
        redirect: None,
        media_type: None,
        format: None,
        document: None,
    },
];

const OPEN_PIECED_BATCH: &[Fetch] = &[
    Fetch {
        second: 50,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/live-page",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/html"),
        format: Some("html"),
        document: Some(
            b"<nav><a href=\"https://news.bbc.co.uk/world#top\">Top news</a><a href=\"https://example.org/from-live\">Org</a></nav><h2>Live \xf0\x9f\x9a\x80</h2><script type=\"application/json\">{\"offers\":{\"price\":99},\"live\":true}</script>",
        ),
    },
    Fetch {
        second: 51,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.com/live.csv",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("text/csv"),
        format: Some("csv"),
        document: Some(b"id,label\n10,alpha\n20,\n"),
    },
    Fetch {
        second: 52,
        nanos: 0,
        crawl: "crawl-2",
        url: "https://example.org/live.json",
        requested: None,
        status: Some(200),
        flag: None,
        headers: &[],
        redirect: None,
        media_type: Some("application/json"),
        format: Some("json"),
        document: Some(b"{\"scores\":[10,20],\"ok\":false}"),
    },
];

const OPEN_UNPIECED_BATCH: &[Fetch] = &[Fetch {
    second: 100,
    nanos: 0,
    crawl: "crawl-2",
    url: "https://example.com/not-pieced-yet",
    requested: None,
    status: Some(200),
    flag: None,
    headers: &[],
    redirect: None,
    media_type: Some("text/html"),
    format: Some("html"),
    document: Some(b"<a href=\"https://example.org/future\">future</a>"),
}];

struct StoredCapture {
    capture_id: String,
    segment: Segment,
    record: CaptureRecord,
    document: Option<Vec<u8>>,
    rows_built: bool,
}

struct QueryCase {
    sql: &'static str,
    ordered: bool,
    bool_columns: &'static [&'static str],
}

const fn ordered(sql: &'static str) -> QueryCase {
    QueryCase {
        sql,
        ordered: true,
        bool_columns: &[],
    }
}

const fn ordered_with_booleans(
    sql: &'static str,
    bool_columns: &'static [&'static str],
) -> QueryCase {
    QueryCase {
        sql,
        ordered: true,
        bool_columns,
    }
}

const fn unordered(sql: &'static str) -> QueryCase {
    QueryCase {
        sql,
        ordered: false,
        bool_columns: &[],
    }
}

const fn unordered_with_booleans(
    sql: &'static str,
    bool_columns: &'static [&'static str],
) -> QueryCase {
    QueryCase {
        sql,
        ordered: false,
        bool_columns,
    }
}

const QUERIES: &[QueryCase] = &[
    ordered("SELECT * FROM captures ORDER BY capture_id"),
    ordered("SELECT * FROM pages ORDER BY url"),
    ordered("SELECT * FROM hosts ORDER BY host"),
    ordered("SELECT * FROM documents ORDER BY capture_id"),
    ordered("SELECT * FROM links ORDER BY capture_id, node_index"),
    ordered("SELECT * FROM dom ORDER BY capture_id, node_index"),
    ordered("SELECT * FROM json ORDER BY capture_id, value_index"),
    ordered("SELECT * FROM csv ORDER BY capture_id, row_index"),
    ordered("SELECT host, pages, last_observed_at FROM hosts ORDER BY pages DESC, host ASC"),
    ordered(
        "SELECT url, observed_at, http_status, flags FROM captures WHERE host = 'shop.example.com' AND flagged ORDER BY observed_at, capture_id",
    ),
    ordered(
        "SELECT url, observed_at, last_attempt_at, last_attempt_http_status FROM pages WHERE observed_at < last_attempt_at ORDER BY url",
    ),
    ordered(
        "SELECT url, host, site, capture_id, observed_at, last_attempt_at, last_attempt_http_status FROM pages WHERE url IN ('https://example.com/twice', 'https://example.com/flaky', 'https://example.com/moved', 'https://example.com/back', 'https://example.com/product', 'https://example.com/subsecond', 'https://example.com/live-page', 'https://example.com/not-pieced-yet') ORDER BY url",
    ),
    ordered(
        "SELECT host, site, suffix, pages, captures, links_to FROM hosts WHERE pages = 0 OR suffix IS NULL OR suffix = 'co.uk' ORDER BY host",
    ),
    ordered(
        "SELECT url, path, query, requested_url FROM captures WHERE query IS NOT NULL OR requested_url <> url ORDER BY url",
    ),
    ordered(
        "SELECT url, http_status, response_time, flags FROM captures WHERE http_status IS NULL OR redirect_url IS NOT NULL ORDER BY http_status NULLS FIRST, url, observed_at",
    ),
    ordered(
        "SELECT url, http_status, response_time FROM captures ORDER BY http_status DESC NULLS LAST, url ASC, capture_id ASC LIMIT 12 OFFSET 3",
    ),
    ordered(
        "SELECT url, format, byte_length FROM captures WHERE flagged = false AND has_body = true AND format IN ('html', 'json', 'csv') ORDER BY byte_length DESC, url ASC, capture_id ASC LIMIT 10",
    ),
    ordered(
        "SELECT url, COALESCE(http_status, -1) AS status_or_missing, CASE WHEN flagged THEN 'flagged' WHEN redirect_url IS NOT NULL THEN 'redirect' ELSE 'ok' END AS outcome FROM captures ORDER BY url, observed_at, capture_id",
    ),
    ordered(
        "SELECT url FROM captures WHERE url LIKE 'https://example.com/%' AND url NOT LIKE 'https://example.com/Table%' ORDER BY url, observed_at, capture_id",
    ),
    ordered(
        "SELECT site, host, COUNT(*) AS captures, COUNT(http_status) AS answered, COUNT(DISTINCT url) AS urls, SUM(byte_length) AS total_bytes, MIN(response_time) AS fastest, MAX(response_time) AS slowest, AVG(response_time) AS mean_time FROM captures GROUP BY site, host ORDER BY host",
    ),
    ordered(
        "SELECT url, COUNT(*) AS fetches, MIN(observed_at) AS first_seen, MAX(observed_at) AS last_seen FROM captures GROUP BY url HAVING COUNT(*) >= 2 ORDER BY fetches DESC, url ASC",
    ),
    ordered(
        "SELECT crawl, format, COUNT(*) AS n, SUM(byte_length) AS bytes FROM captures WHERE format IS NOT NULL GROUP BY crawl, format HAVING COUNT(*) >= 1 ORDER BY crawl, format",
    ),
    ordered(
        "SELECT COUNT(*) AS n, SUM(byte_length) AS bytes, MIN(response_time) AS min_rt, MAX(response_time) AS max_rt, AVG(response_time) AS avg_rt FROM captures WHERE http_status = 999",
    ),
    ordered("SELECT DISTINCT site, crawl FROM captures ORDER BY site, crawl"),
    ordered("SELECT DISTINCT http_status FROM captures ORDER BY http_status NULLS LAST"),
    ordered(
        "SELECT c.url, d.parse_error, LENGTH(d.text) AS chars, d.text FROM documents d JOIN captures c USING (capture_id) WHERE c.format IN ('unparsed', 'xml') OR c.url = 'https://example.com/live-page' ORDER BY c.url",
    ),
    ordered(
        "SELECT c.url, d.parse_error FROM documents d JOIN captures c USING (capture_id) WHERE d.parse_error IS NOT NULL ORDER BY c.url",
    ),
    ordered("SELECT COUNT(*) AS total_docs, COUNT(parse_error) AS failed_docs FROM documents"),
    ordered_with_booleans(
        "SELECT c.url, c.has_body, d.capture_id IS NOT NULL AS has_document, d.parse_error FROM captures c LEFT JOIN documents d USING (capture_id) WHERE c.url IN ('https://example.com/old', 'https://example.com/not-pieced-yet', 'https://example.com/live-page', 'https://example.com/broken.xml', 'https://example.com/cafe.txt') ORDER BY c.url, c.observed_at",
        &["has_document"],
    ),
    ordered(
        "SELECT p.url, d.node_index, d.name, d.text, d.text_direct, d.text_start, d.text_end FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'h2' ORDER BY p.url, d.node_index",
    ),
    ordered(
        "SELECT c.url, c.observed_at, d.node_index, d.text FROM dom d JOIN captures c USING (capture_id) WHERE d.name = 'p' ORDER BY c.url, c.observed_at, d.capture_id, d.node_index",
    ),
    ordered(
        "SELECT d.text, d.depth, d.name, d.node_index FROM dom d JOIN pages p USING (capture_id) WHERE d.kind = 'element' AND d.depth <= 3 AND p.host = 'example.com' ORDER BY p.url, d.node_index",
    ),
    ordered(
        "SELECT d.name, COUNT(*) AS nodes, MAX(d.depth) AS max_depth FROM dom d WHERE d.kind = 'element' GROUP BY d.name HAVING COUNT(*) >= 2 ORDER BY nodes DESC, d.name ASC",
    ),
    ordered(
        "SELECT p.url, d.node_index, d.kind, d.value, d.attributes FROM dom d JOIN pages p USING (capture_id) WHERE d.kind = 'comment' OR d.text = '' ORDER BY p.url, d.node_index",
    ),
    ordered(
        "SELECT p.url, d.node_index, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.text LIKE '%Caf%' ORDER BY p.url, d.node_index",
    ),
    ordered(
        "SELECT p.url, parent.name AS parent_name, child.name AS child_name, child.text AS child_text FROM dom child JOIN dom parent ON child.capture_id = parent.capture_id AND child.parent_index = parent.node_index JOIN pages p ON p.capture_id = child.capture_id WHERE parent.name = 'nav' AND child.kind = 'element' ORDER BY p.url, child.node_index",
    ),
    ordered(
        "SELECT p.url, l.node_index, l.target_url, l.anchor_text, l.fragment FROM dom nav JOIN links l ON l.capture_id = nav.capture_id AND l.node_index BETWEEN nav.node_index AND nav.subtree_end_index JOIN pages p ON p.capture_id = nav.capture_id WHERE nav.name = 'nav' ORDER BY p.url, l.node_index",
    ),
    ordered_with_booleans(
        "SELECT l.target_url, l.anchor_text, l.anchor_text IS NULL AS anchor_is_null, l.anchor_text = '' AS anchor_is_empty, l.fragment FROM links l ORDER BY l.capture_id, l.node_index",
        &["anchor_is_null", "anchor_is_empty"],
    ),
    ordered(
        "SELECT p.url, COUNT(l.node_index) AS link_count FROM pages p LEFT JOIN links l USING (capture_id) GROUP BY p.url ORDER BY link_count DESC, p.url ASC",
    ),
    ordered(
        "SELECT h.host, h.pages, COUNT(p.url) AS joined_pages FROM hosts h LEFT JOIN pages p USING (host) GROUP BY h.host, h.pages ORDER BY h.host",
    ),
    ordered(
        "SELECT p.url, j.node_index, d.name AS script_tag, j.path, j.array_indices, j.kind, j.raw, j.string_value FROM json j JOIN pages p USING (capture_id) LEFT JOIN dom d ON d.capture_id = j.capture_id AND d.node_index = j.node_index ORDER BY p.url, j.value_index",
    ),
    ordered(
        "SELECT c.url, parent.path AS parent_path, child.path AS child_path, child.kind, child.raw FROM json child JOIN json parent ON child.capture_id = parent.capture_id AND child.parent_index = parent.value_index JOIN captures c ON c.capture_id = child.capture_id WHERE parent.kind = 'array' ORDER BY c.url, child.value_index",
    ),
    ordered(
        "SELECT c.url, j.raw FROM json j JOIN captures c USING (capture_id) WHERE j.path = '[\"offers\",\"price\"]' ORDER BY c.url",
    ),
    ordered(
        "SELECT p.url, v.row_index, v.cells, v.raw FROM csv v JOIN pages p USING (capture_id) ORDER BY p.url, v.row_index",
    ),
    ordered(
        "SELECT c.format, COUNT(*) AS csv_rows, MIN(v.row_index) AS first_row, MAX(v.row_index) AS last_row FROM csv v JOIN captures c USING (capture_id) GROUP BY c.format ORDER BY c.format",
    ),
    ordered(
        "WITH page_links AS (SELECT p.host, l.target_host, COUNT(*) AS n FROM pages p JOIN links l USING (capture_id) GROUP BY p.host, l.target_host) SELECT host, target_host, n FROM page_links WHERE n >= 1 ORDER BY host, target_host",
    ),
    ordered("SELECT url FROM pages WHERE capture_id IN (SELECT capture_id FROM json) ORDER BY url"),
    ordered(
        "SELECT url FROM pages p WHERE NOT EXISTS (SELECT 1 FROM links l WHERE l.capture_id = p.capture_id) ORDER BY url",
    ),
    ordered(
        "SELECT (SELECT COUNT(*) FROM captures) AS captures, (SELECT COUNT(*) FROM pages) AS pages, (SELECT COUNT(*) FROM hosts) AS hosts, (SELECT COUNT(*) FROM documents) AS documents, (SELECT COUNT(*) FROM links) AS links, (SELECT COUNT(*) FROM dom) AS dom, (SELECT COUNT(*) FROM json) AS json, (SELECT COUNT(*) FROM csv) AS csv",
    ),
    ordered(
        "SELECT capture_id FROM captures EXCEPT SELECT capture_id FROM documents ORDER BY capture_id",
    ),
    ordered(
        "SELECT capture_id FROM pages INTERSECT SELECT capture_id FROM csv ORDER BY capture_id",
    ),
    ordered(
        "SELECT 'page' AS source, url AS item FROM pages WHERE host = 'bbc.co.uk' UNION ALL SELECT 'link' AS source, target_url AS item FROM links WHERE target_host = 'bbc.co.uk' ORDER BY source, item",
    ),
    ordered(
        "SELECT d.text, d.text_end - d.text_start AS span, d.name, d.text AS text_again FROM dom d JOIN pages p USING (capture_id) WHERE d.name IN ('h1', 'h2') ORDER BY p.url, d.node_index",
    ),
    ordered(
        "SELECT host, url, ROW_NUMBER() OVER (PARTITION BY host ORDER BY observed_at ASC, capture_id ASC) AS seq, COUNT(*) OVER (PARTITION BY host) AS host_total FROM captures ORDER BY host, seq",
    ),
    ordered("SELECT UPPER(site) || ':' || LOWER(host) AS label, pages FROM hosts ORDER BY label"),
    unordered("SELECT host, pages, captures FROM hosts WHERE pages > 0"),
    unordered("SELECT DISTINCT site FROM captures"),
    unordered("SELECT url, format FROM captures WHERE has_body AND NOT flagged"),
    unordered_with_booleans(
        "SELECT url, http_status >= 400 AS is_error FROM captures",
        &["is_error"],
    ),
    unordered("SELECT capture_id, name, text FROM dom WHERE name = 'h2'"),
    unordered("SELECT target_host, fragment FROM links WHERE fragment IS NOT NULL"),
    unordered("SELECT path, raw FROM json WHERE kind = 'number'"),
    unordered("SELECT capture_id, row_index, raw FROM csv"),
    unordered("SELECT capture_id, parse_error FROM documents"),
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn format_utc_rfc3339(nanos: i64) -> String {
    let secs = nanos.div_euclid(NANOS_PER_SECOND);
    let subsec = nanos.rem_euclid(NANOS_PER_SECOND);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    if subsec == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    } else if subsec % 1_000_000 == 0 {
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
            subsec / 1_000_000
        )
    } else if subsec % 1_000 == 0 {
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:06}Z",
            subsec / 1_000
        )
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{subsec:09}Z")
    }
}

fn format_from_str(name: &str) -> Format {
    match name {
        "html" => Format::Html,
        "xml" => Format::Xml,
        "json" => Format::Json,
        "csv" => Format::Csv,
        "tsv" => Format::Tsv,
        "unparsed" => Format::Unparsed,
        other => panic!("unexpected format {other}"),
    }
}

fn site_for_url(url: &str) -> String {
    let parsed = Url::parse(url).unwrap();
    let host = parsed.host_str().unwrap();
    site_of_host(host).unwrap()
}

fn record_fetch(store: &mut Store, fetch: &Fetch, rows_built: bool) -> StoredCapture {
    let segment = Segment::from_key(&site_for_url(fetch.url));
    let at = (EPOCH_SECONDS + fetch.second) * NANOS_PER_SECOND + fetch.nanos;
    let mut record = CaptureRecord::new(fetch.url, at, fetch.crawl);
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
    record.media_type = fetch.media_type.map(str::to_owned);
    record.format = fetch.format.map(str::to_owned);
    let kept = store
        .record_response(&segment, record.clone(), fetch.document, fetch.document)
        .unwrap();
    StoredCapture {
        capture_id: hex(&kept.capture_id),
        segment,
        record,
        document: fetch.document.map(<[u8]>::to_vec),
        rows_built,
    }
}

fn open_indexed_counts(dir: &Path) -> HashMap<Segment, u64> {
    let mut counts = HashMap::new();
    for files in snapshot(dir).unwrap() {
        let count: u64 = files
            .archives
            .iter()
            .filter(|of| of.open())
            .map(|of| of.count())
            .sum();
        if count > 0 {
            counts.insert(files.segment, count);
        }
    }
    counts
}

async fn wait_for_open_batches(dir: &Path, expected: &HashMap<Segment, u64>) {
    let started = Instant::now();
    loop {
        if open_indexed_counts(dir) == *expected {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for open batches: got {:?}, expected {:?}",
            open_indexed_counts(dir),
            expected
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn build_corpus(dir: &Path, readers: &Arc<Readers>) -> (Vec<StoredCapture>, String) {
    fixture::keys(dir);
    let mut store = Store::open(dir).unwrap();
    let mut captures = Vec::new();
    let mut batch_one_segments = Vec::new();
    for fetch in SEALED_BATCH_ONE {
        let capture = record_fetch(&mut store, fetch, true);
        if !batch_one_segments.contains(&capture.segment) {
            batch_one_segments.push(capture.segment.clone());
        }
        captures.push(capture);
    }
    for segment in &batch_one_segments {
        store.finish_index(segment).unwrap();
    }
    let mut batch_two_segments = Vec::new();
    for fetch in SEALED_BATCH_TWO {
        let capture = record_fetch(&mut store, fetch, true);
        if !batch_two_segments.contains(&capture.segment) {
            batch_two_segments.push(capture.segment.clone());
        }
        captures.push(capture);
    }
    for segment in &batch_two_segments {
        store.finish_index(segment).unwrap();
    }
    build_missing_rows(dir, &AtomicBool::new(false)).unwrap();

    let mut expected_open = HashMap::new();
    {
        let running = RowsBuilder::start(dir.to_owned(), Arc::clone(readers), |error| {
            panic!("{error}")
        });
        store.tell_when_changed(running.waker());
        for fetch in OPEN_PIECED_BATCH {
            let capture = record_fetch(&mut store, fetch, true);
            *expected_open.entry(capture.segment.clone()).or_insert(0) += 1;
            captures.push(capture);
        }
        wait_for_open_batches(dir, &expected_open).await;
    }

    for fetch in OPEN_UNPIECED_BATCH {
        captures.push(record_fetch(&mut store, fetch, false));
    }

    (captures, hex(store.peer().as_bytes()))
}

struct RefCapture {
    capture_id: String,
    url: String,
    host: Option<String>,
    site: String,
    path: Option<String>,
    query: Option<String>,
    requested_url: String,
    redirect_url: Option<String>,
    follows: Option<String>,
    observed_at_nanos: i64,
    observed_at: String,
    response_time: Option<i64>,
    http_status: Option<i64>,
    flagged: bool,
    flags_json: String,
    has_body: bool,
    media_type: Option<String>,
    format: Option<String>,
    byte_length: Option<i64>,
    content_sha256: Option<String>,
    fetch_method: String,
    fetch_browser: Option<String>,
    fetch_country: Option<String>,
    crawl: String,
    peer: String,
}

struct RefPage {
    url: String,
    host: Option<String>,
    site: String,
    capture_id: String,
    observed_at: String,
    fetch_method: String,
    fetch_browser: Option<String>,
    last_attempt_at: String,
    last_attempt_http_status: Option<i64>,
}

fn create_reference_schema(conn: &Connection) {
    conn.execute_batch(
        "
        PRAGMA case_sensitive_like = ON;

        CREATE TABLE captures (
            capture_id TEXT,
            url TEXT,
            host TEXT,
            site TEXT,
            path TEXT,
            query TEXT,
            requested_url TEXT,
            redirect_url TEXT,
            follows TEXT,
            observed_at TEXT,
            response_time INTEGER,
            http_status INTEGER,
            flagged BOOLEAN,
            flags TEXT,
            has_body BOOLEAN,
            media_type TEXT,
            format TEXT,
            byte_length INTEGER,
            content_sha256 TEXT,
            fetch_method TEXT,
            fetch_browser TEXT,
            fetch_country TEXT,
            crawl TEXT,
            fleet_id TEXT,
            peer TEXT
        );

        CREATE TABLE pages (
            url TEXT,
            host TEXT,
            site TEXT,
            capture_id TEXT,
            observed_at TEXT,
            fetch_method TEXT,
            fetch_browser TEXT,
            last_attempt_at TEXT,
            last_attempt_http_status INTEGER
        );

        CREATE TABLE hosts (
            host TEXT,
            site TEXT,
            suffix TEXT,
            pages INTEGER,
            captures INTEGER,
            first_observed_at TEXT,
            last_observed_at TEXT,
            links_to TEXT
        );

        CREATE TABLE documents (
            capture_id TEXT,
            text TEXT,
            parse_error TEXT
        );

        CREATE TABLE links (
            capture_id TEXT,
            node_index INTEGER,
            raw_href TEXT,
            anchor_text TEXT,
            target_url TEXT,
            target_host TEXT,
            fragment TEXT
        );

        CREATE TABLE dom (
            capture_id TEXT,
            node_index INTEGER,
            parent_index INTEGER,
            subtree_end_index INTEGER,
            sibling_index INTEGER,
            depth INTEGER,
            kind TEXT,
            name TEXT,
            namespace TEXT,
            value TEXT,
            attributes TEXT,
            text_direct TEXT,
            text TEXT,
            text_start INTEGER,
            text_end INTEGER
        );

        CREATE TABLE json (
            capture_id TEXT,
            node_index INTEGER,
            value_index INTEGER,
            parent_index INTEGER,
            path TEXT,
            array_indices TEXT,
            kind TEXT,
            raw TEXT,
            string_value TEXT
        );

        CREATE TABLE csv (
            capture_id TEXT,
            row_index INTEGER,
            cells TEXT,
            raw TEXT
        );
        ",
    )
    .unwrap();
}

fn populate_reference_db(captures: &[StoredCapture], peer: &str) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    create_reference_schema(&conn);

    let mut ref_captures = Vec::with_capacity(captures.len());
    let mut links_by_capture: HashMap<String, Vec<String>> = HashMap::new();

    for stored in captures {
        if !stored.rows_built {
            continue;
        }
        let parsed_url = Url::parse(&stored.record.url).ok();
        let flags = stored.record.flags();
        let flagged = !flags.is_empty();
        let flags_json = serde_json::to_string(&flags).unwrap();
        let has_body = stored.document.is_some();
        let byte_length = stored
            .document
            .as_ref()
            .map(|doc| i64::try_from(doc.len()).unwrap());
        let content_sha256 = stored
            .document
            .as_ref()
            .map(|doc| hex(&owc_store::record::sha256(doc)));
        let observed_at = format_utc_rfc3339(stored.record.observed_at);

        let rc = RefCapture {
            capture_id: stored.capture_id.clone(),
            url: stored.record.url.clone(),
            host: parsed_url
                .as_ref()
                .and_then(|u| u.host_str().map(str::to_owned)),
            site: stored.segment.site.clone(),
            path: parsed_url.as_ref().map(|u| u.path().to_owned()),
            query: parsed_url
                .as_ref()
                .and_then(|u| u.query().map(str::to_owned)),
            requested_url: stored.record.requested_url.clone(),
            redirect_url: stored.record.redirect_url.clone(),
            follows: stored
                .record
                .follows
                .map(|id| id.iter().map(|b| format!("{b:02x}")).collect()),
            observed_at_nanos: stored.record.observed_at,
            observed_at,
            response_time: stored
                .record
                .response_time
                .map(|ms| i64::try_from(ms).unwrap()),
            http_status: stored.record.http_status.map(i64::from),
            flagged,
            flags_json,
            has_body,
            media_type: stored.record.media_type.clone(),
            format: stored.record.format.clone(),
            byte_length,
            content_sha256,
            fetch_method: stored.record.fetch_method.clone(),
            fetch_browser: stored.record.fetch_browser.clone(),
            fetch_country: stored.record.fetch_country.clone().map(|(code, _)| code),
            crawl: stored.record.crawl.clone(),
            peer: peer.to_owned(),
        };

        conn.execute(
            "INSERT INTO captures VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
            params![
                rc.capture_id,
                rc.url,
                rc.host,
                rc.site,
                rc.path,
                rc.query,
                rc.requested_url,
                rc.redirect_url,
                rc.follows,
                rc.observed_at,
                rc.response_time,
                rc.http_status,
                i64::from(rc.flagged),
                rc.flags_json,
                i64::from(rc.has_body),
                rc.media_type,
                rc.format,
                rc.byte_length,
                rc.content_sha256,
                rc.fetch_method,
                rc.fetch_browser,
                rc.fetch_country,
                rc.crawl,
                fixture::fleet().key.public().to_string(),
                rc.peer,
            ],
        )
        .unwrap();

        if stored.rows_built
            && let Some(doc_bytes) = stored.document.as_deref()
        {
            let format = stored
                .record
                .format
                .as_deref()
                .map_or(Format::Unparsed, format_from_str);
            let content_type = if stored.record.fetch_method == "browser" {
                Some("text/html; charset=utf-8".to_owned())
            } else {
                first_header(&stored.record, b"content-type")
                    .map(|value| String::from_utf8_lossy(value).into_owned())
            };
            let decoded = characters(doc_bytes, format, content_type.as_deref());
            let page_url = Url::parse(&stored.record.url).unwrap();
            match parse(doc_bytes, format, content_type.as_deref(), &page_url) {
                Ok(rows) => {
                    conn.execute(
                        "INSERT INTO documents VALUES (?1, ?2, NULL)",
                        params![stored.capture_id, decoded.text],
                    )
                    .unwrap();
                    if let Some(dom) = rows.dom {
                        for node in &dom.nodes {
                            let attrs = node.attributes.as_ref().map(|pairs| {
                                let mut map = serde_json::Map::new();
                                for (k, v) in pairs {
                                    map.insert(k.clone(), serde_json::Value::String(v.clone()));
                                }
                                serde_json::Value::Object(map).to_string()
                            });
                            conn.execute(
                                "INSERT INTO dom VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                                params![
                                    stored.capture_id,
                                    i64::try_from(node.node_index).unwrap(),
                                    node.parent_index.map(|i| i64::try_from(i).unwrap()),
                                    i64::try_from(node.subtree_end_index).unwrap(),
                                    i64::try_from(node.sibling_index).unwrap(),
                                    i64::try_from(node.depth).unwrap(),
                                    node.kind.as_str(),
                                    node.name,
                                    node.namespace,
                                    node.value,
                                    attrs,
                                    node.text_direct,
                                    dom.text_of(node.node_index),
                                    i64::try_from(node.text_start).unwrap(),
                                    i64::try_from(node.text_end).unwrap(),
                                ],
                            )
                            .unwrap();
                        }
                    }
                    for link in &rows.links {
                        links_by_capture
                            .entry(stored.capture_id.clone())
                            .or_default()
                            .push(link.target_host.clone());
                        conn.execute(
                            "INSERT INTO links VALUES (?1,?2,?3,?4,?5,?6,?7)",
                            params![
                                stored.capture_id,
                                i64::try_from(link.node_index).unwrap(),
                                link.raw_href,
                                link.anchor_text,
                                link.target_url,
                                link.target_host,
                                link.fragment,
                            ],
                        )
                        .unwrap();
                    }
                    for row in &rows.json {
                        let indices: Vec<i64> = row
                            .array_indices
                            .iter()
                            .map(|&i| i64::try_from(i).unwrap())
                            .collect();
                        conn.execute(
                            "INSERT INTO json VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                            params![
                                stored.capture_id,
                                row.node_index.map(|i| i64::try_from(i).unwrap()),
                                i64::try_from(row.value_index).unwrap(),
                                row.parent_index.map(|i| i64::try_from(i).unwrap()),
                                row.path,
                                serde_json::to_string(&indices).unwrap(),
                                row.kind.as_str(),
                                row.raw,
                                row.string_value,
                            ],
                        )
                        .unwrap();
                    }
                    for row in &rows.csv {
                        conn.execute(
                            "INSERT INTO csv VALUES (?1,?2,?3,?4)",
                            params![
                                stored.capture_id,
                                i64::try_from(row.row_index).unwrap(),
                                serde_json::to_string(&row.cells).unwrap(),
                                row.raw,
                            ],
                        )
                        .unwrap();
                    }
                }
                Err(error) => {
                    conn.execute(
                        "INSERT INTO documents VALUES (?1, ?2, ?3)",
                        params![stored.capture_id, decoded.text, error.as_str()],
                    )
                    .unwrap();
                }
            }
        }

        ref_captures.push(rc);
    }

    let mut by_url: BTreeMap<&str, Vec<&RefCapture>> = BTreeMap::new();
    for capture in &ref_captures {
        by_url.entry(&capture.url).or_default().push(capture);
    }

    let newer_first = |a: &&RefCapture, b: &&RefCapture| {
        b.observed_at_nanos
            .cmp(&a.observed_at_nanos)
            .then_with(|| a.capture_id.cmp(&b.capture_id))
    };

    let mut ref_pages = Vec::new();
    for (url, mut group) in by_url {
        group.sort_by(newer_first);
        let last_attempt = group[0];
        let latest_unflagged = group.iter().copied().find(|capture| !capture.flagged);
        if let Some(chosen) = latest_unflagged
            && chosen.redirect_url.is_none()
        {
            let page = RefPage {
                url: url.to_owned(),
                host: chosen.host.clone(),
                site: chosen.site.clone(),
                capture_id: chosen.capture_id.clone(),
                observed_at: chosen.observed_at.clone(),
                fetch_method: chosen.fetch_method.clone(),
                fetch_browser: chosen.fetch_browser.clone(),
                last_attempt_at: last_attempt.observed_at.clone(),
                last_attempt_http_status: last_attempt.http_status,
            };
            conn.execute(
                "INSERT INTO pages VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    page.url,
                    page.host,
                    page.site,
                    page.capture_id,
                    page.observed_at,
                    page.fetch_method,
                    page.fetch_browser,
                    page.last_attempt_at,
                    page.last_attempt_http_status,
                ],
            )
            .unwrap();
            ref_pages.push(page);
        }
    }

    let mut captures_by_host: BTreeMap<&str, Vec<&RefCapture>> = BTreeMap::new();
    for capture in &ref_captures {
        if let Some(host) = capture.host.as_deref() {
            captures_by_host.entry(host).or_default().push(capture);
        }
    }

    for (host, host_captures) in captures_by_host {
        let host_site = site_of_host(host);
        let host_suffix = suffix_of_host(host);
        let first_nanos = host_captures
            .iter()
            .map(|c| c.observed_at_nanos)
            .min()
            .unwrap();
        let last_nanos = host_captures
            .iter()
            .map(|c| c.observed_at_nanos)
            .max()
            .unwrap();
        let host_pages: Vec<&RefPage> = ref_pages
            .iter()
            .filter(|page| page.host.as_deref() == Some(host))
            .collect();
        let mut outbound: BTreeMap<String, i64> = BTreeMap::new();
        for page in &host_pages {
            if let Some(targets) = links_by_capture.get(&page.capture_id) {
                for target_host in targets {
                    if let (Some(target_site), Some(own_site)) =
                        (site_of_host(target_host), host_site.as_deref())
                        && target_site != own_site
                    {
                        *outbound.entry(target_site).or_insert(0) += 1;
                    }
                }
            }
        }
        let mut links_map = serde_json::Map::new();
        for (target_site, count) in outbound {
            links_map.insert(target_site, serde_json::Value::from(count));
        }
        let links_to = serde_json::Value::Object(links_map).to_string();
        conn.execute(
            "INSERT INTO hosts VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                host,
                host_site,
                host_suffix,
                i64::try_from(host_pages.len()).unwrap(),
                i64::try_from(host_captures.len()).unwrap(),
                format_utc_rfc3339(first_nanos),
                format_utc_rfc3339(last_nanos),
                links_to,
            ],
        )
        .unwrap();
    }

    conn
}

fn query_sqlite(
    conn: &Connection,
    sql: &str,
    bool_columns: &[&str],
) -> (Vec<String>, Vec<Vec<Value>>) {
    let mut stmt = conn.prepare(sql).unwrap();
    let count = stmt.column_count();
    let columns: Vec<String> = (0..count)
        .map(|index| stmt.column_name(index).unwrap().to_owned())
        .collect();
    for expected_bool in bool_columns {
        assert!(
            columns.iter().any(|column| column == expected_bool),
            "declared boolean column `{expected_bool}` not found in `{sql}` columns {columns:?}"
        );
    }
    let is_bool_column: Vec<bool> = stmt
        .columns()
        .enumerate()
        .map(|(index, column)| {
            column
                .decl_type()
                .is_some_and(|decl| decl.eq_ignore_ascii_case("BOOLEAN"))
                || bool_columns.contains(&columns[index].as_str())
        })
        .collect();
    let rows = stmt
        .query_map([], |row| {
            let mut cells = Vec::with_capacity(count);
            for (index, &is_bool) in is_bool_column.iter().enumerate() {
                let cell = match row.get_ref(index)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(number) => {
                        if is_bool {
                            match number {
                                0 => Value::Boolean(false),
                                1 => Value::Boolean(true),
                                other => panic!(
                                    "non-boolean integer {other} in boolean column `{}` for `{sql}`",
                                    columns[index]
                                ),
                            }
                        } else {
                            Value::Integer(number)
                        }
                    }
                    ValueRef::Real(number) => Value::Float(number),
                    ValueRef::Text(bytes) => {
                        Value::Text(String::from_utf8(bytes.to_vec()).unwrap())
                    }
                    ValueRef::Blob(_) => panic!("unexpected blob from sqlite for {sql}"),
                };
                cells.push(cell);
            }
            Ok(cells)
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    (columns, rows)
}

async fn query_owc(
    dir: &Path,
    sql: &str,
    readers: &Arc<Readers>,
) -> (Vec<String>, Vec<Vec<Value>>) {
    let mut answer = ask(dir, sql, QueryLimits::of_this_machine().unwrap(), readers)
        .await
        .unwrap_or_else(|error| panic!("owc query failed for `{sql}`: {error}"));
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap_or_else(|error| panic!("owc stream failed for `{sql}`: {error}")));
    }
    (answer.columns, rows)
}

fn cells_match(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Null, Value::Null) => true,
        (Value::Boolean(a), Value::Boolean(b)) => a == b,
        (Value::Integer(a), Value::Integer(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => (a.is_nan() && b.is_nan()) || (a - b).abs() <= 1e-9,
        (Value::Text(a), Value::Text(b)) => a == b,
        _ => false,
    }
}

fn value_cmp(a: &Value, b: &Value) -> Ordering {
    let rank = |value: &Value| match value {
        Value::Null => 0,
        Value::Boolean(_) => 1,
        Value::Integer(_) => 2,
        Value::Float(_) => 3,
        Value::Text(_) => 4,
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Boolean(x), Value::Boolean(y)) => x.cmp(y),
        (Value::Integer(x), Value::Integer(y)) => x.cmp(y),
        (Value::Float(x), Value::Float(y)) => x.total_cmp(y),
        (Value::Text(x), Value::Text(y)) => x.cmp(y),
        _ => unreachable!(),
    })
}

fn row_cmp(a: &[Value], b: &[Value]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        for (x, y) in a.iter().zip(b) {
            let order = value_cmp(x, y);
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    })
}

fn assert_results_match(
    sql: &str,
    ordered: bool,
    owc_cols: &[String],
    owc_rows: &[Vec<Value>],
    ref_cols: &[String],
    ref_rows: &[Vec<Value>],
) {
    assert_eq!(
        owc_cols, ref_cols,
        "column names differ for `{sql}`:\n  owc: {owc_cols:?}\n  ref: {ref_cols:?}"
    );
    assert_eq!(
        owc_rows.len(),
        ref_rows.len(),
        "row count differs for `{sql}`: owc={}, ref={}\n  owc: {owc_rows:?}\n  ref: {ref_rows:?}",
        owc_rows.len(),
        ref_rows.len()
    );
    assert!(
        !owc_rows.is_empty(),
        "query `{sql}` returned no rows in either engine"
    );
    if ordered {
        for (row_index, (actual, expected)) in owc_rows.iter().zip(ref_rows).enumerate() {
            assert_eq!(actual.len(), expected.len());
            for (col_index, (a, e)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    cells_match(a, e),
                    "mismatch for `{sql}` at row {row_index}, column `{}` ({col_index}):\n  owc: {a:?}\n  ref: {e:?}\n  full owc row: {actual:?}\n  full ref row: {expected:?}",
                    owc_cols[col_index],
                );
            }
        }
    } else {
        let mut owc_sorted = owc_rows.to_vec();
        owc_sorted.sort_by(|a, b| row_cmp(a, b));
        let mut ref_sorted = ref_rows.to_vec();
        ref_sorted.sort_by(|a, b| row_cmp(a, b));
        for (row_index, (actual, expected)) in owc_sorted.iter().zip(&ref_sorted).enumerate() {
            for (col_index, (a, e)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    cells_match(a, e),
                    "unordered mismatch for `{sql}` at sorted row {row_index}, column `{}` ({col_index}):\n  owc: {a:?}\n  ref: {e:?}\n  all owc sorted: {owc_sorted:?}\n  all ref sorted: {ref_sorted:?}",
                    owc_cols[col_index],
                );
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_return_the_same_answers_as_sqlite_on_the_same_corpus() {
    let dir = tempfile::tempdir().unwrap();
    let readers = Readers::new();
    let (captures, peer) = build_corpus(dir.path(), &readers).await;
    let subsecond: Vec<&StoredCapture> = captures
        .iter()
        .filter(|capture| {
            capture.record.url == "https://example.com/subsecond" && capture.record.flag.is_none()
        })
        .collect();
    assert_eq!(subsecond.len(), 2);
    assert!(
        subsecond[0].record.observed_at < subsecond[1].record.observed_at
            && subsecond[0].capture_id < subsecond[1].capture_id,
        "subsecond captures must have earlier.capture_id < later.capture_id so truncating nanoseconds changes pages selection"
    );
    let segments = snapshot(dir.path()).unwrap();
    let example = segments
        .iter()
        .find(|files| files.segment == Segment::from_key("example.com"))
        .unwrap();
    assert!(example.archives.iter().filter(|of| !of.open()).count() >= 2);
    assert!(
        example
            .archives
            .iter()
            .any(|of| of.open() && !of.files.is_empty())
    );
    let conn = populate_reference_db(&captures, &peer);

    for table in [
        "captures",
        "pages",
        "hosts",
        "documents",
        "links",
        "dom",
        "json",
        "csv",
    ] {
        let count_sql = format!("SELECT COUNT(*) AS n FROM {table}");
        let (_, owc_rows) = query_owc(dir.path(), &count_sql, &readers).await;
        assert!(
            matches!(owc_rows.as_slice(), [row] if matches!(row.as_slice(), [Value::Integer(n)] if *n > 0)),
            "expected non-empty table `{table}`, got {owc_rows:?}"
        );
    }

    for case in QUERIES {
        let (owc_cols, owc_rows) = query_owc(dir.path(), case.sql, &readers).await;
        let (ref_cols, ref_rows) = query_sqlite(&conn, case.sql, case.bool_columns);
        assert_results_match(
            case.sql,
            case.ordered,
            &owc_cols,
            &owc_rows,
            &ref_cols,
            &ref_rows,
        );
    }
}
