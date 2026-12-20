use owc_store::{CaptureRecord, Segment, Store, header};

pub const QUESTIONS: &[&str] = &[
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

pub struct Fetch {
    second: i64,
    pub url: &'static str,
    requested: Option<&'static str>,
    status: Option<u16>,
    flag: Option<&'static str>,
    headers: &'static [(&'static str, &'static str)],
    redirect: Option<&'static str>,
    document: Option<&'static str>,
}

pub const FETCHES: &[Fetch] = &[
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

pub fn record(store: &mut Store, fetch: &Fetch) -> Segment {
    let segment = Segment::from_key(site_of(fetch.url));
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
    store.record_response(&segment, record, body, body).unwrap();
    segment
}

pub const UNSEALED: Fetch = Fetch {
    second: 100,
    requested: None,
    url: "https://example.com/not-sealed-yet",
    status: Some(200),
    flag: None,
    headers: &[],
    redirect: None,
    document: Some("<a href=/open>open</a>"),
};
