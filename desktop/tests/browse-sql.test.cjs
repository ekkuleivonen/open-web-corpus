const assert = require("node:assert/strict");
const { test } = require("node:test");
const fs = require("node:fs");
const path = require("node:path");
const load = require("./loader.cjs")({});
const sql = load("@/features/browse/sql");

test("the split-holder checks use the desktop’s exact Browse reads and SQL drafts", () => {
  const site = "example.com";
  const statements = [
    sql.timelineSql(site, "https://example.com/product", 0),
    sql.documentContentSql(site, "product"),
    sql.outgoingLinksSql(site, "links"),
    sql.incomingLinksSql("https://example.com/"),
    sql.capturedSitesSql(),
    sql.rowCountSql(site, "product", "dom"),
    sql.rowCountSql(site, "product", "json"),
    sql.rowCountSql(site, "table.csv", "csv"),
    sql.domRowsSql(site, "product", 0),
    sql.jsonRowsSql(site, "product", 0),
    sql.csvRowsSql(site, "table.csv", 0),
    sql.rowsDraftSql(site, "product", "dom"),
    sql.rowsDraftSql(site, "product", "json"),
    sql.rowsDraftSql(site, "table.csv", "csv"),
  ];
  const file = path.join(__dirname, "../../crates/owc/src/running_peer/tests/sealed/distributed/browse.sql");
  const queries = statements.join(";\n\n") + ";\n";
  if (process.env.OWC_WRITE_ANSWERS) fs.writeFileSync(file, queries);
  assert.equal(fs.readFileSync(file, "utf8").replace(/\r\n/g, "\n"), queries);
});

function peer(t) {
  const owc = require("./peer.cjs")(t);
  return (query) =>
    owc("sql", query)
      .trim()
      .split("\n")
      .slice(1, -1)
      .map((line) => line.trim().split(/\s{2,}/));
}

function emptyTables(query) {
  const tables = ["captures", "pages", "documents", "dom", "links", "json", "csv", "hosts"];
  const inputs = tables.map((table) => `${table} AS (SELECT * FROM ${table} LIMIT 0)`);
  return `WITH ${inputs.join(", ")} ${query}`;
}

const sidecar = { skip: !process.env.OWC_TEST_PEER };

test("every Browse SQL statement executes cleanly against the real peer schema", sidecar, (t) => {
  const ask = peer(t);
  const site = "example.com";
  const statements = [
    sql.timelineSql(site, "https://example.com/product", 0),
    sql.documentContentSql(site, "product"),
    sql.outgoingLinksSql(site, "links"),
    sql.incomingLinksSql("https://example.com/"),
    sql.capturedSitesSql(),
    sql.domRowsSql(site, "product", 0),
    sql.jsonRowsSql(site, "product", 0),
    sql.csvRowsSql(site, "table.csv", 0),
    sql.rowsDraftSql(site, "product", "dom"),
    sql.rowsDraftSql(site, "product", "json"),
    sql.rowsDraftSql(site, "table.csv", "csv"),
  ];
  for (const query of statements) {
    assert.deepEqual(ask(emptyTables(query)), []);
  }
  for (const table of ["dom", "json", "csv"]) {
    assert.deepEqual(ask(emptyTables(sql.rowCountSql(site, "product", table))), [["0"]]);
  }
  const preview = "SELECT p.url FROM pages p WHERE p.site = 'o''neil.example'";
  const target = "https://o'neil.example/it's";
  assert.deepEqual(ask(emptyTables(sql.rowsSql(preview, target, true))), []);
  assert.deepEqual(ask(emptyTables(sql.rowsSql(preview, target, false))), []);
  assert.deepEqual(ask(emptyTables(sql.countSql(preview, target))), [["0", "0", "0"]]);
});

test("timelineSql preserves flagged captures, breaks timestamp ties and computes previous_hash across pages", sidecar, (t) => {
  const ask = peer(t);
  const source = `WITH captures AS (
    SELECT 'c' || lpad(CAST(n AS VARCHAR), 2, '0') AS capture_id,
           CASE WHEN n <= 3 THEN 54 ELSE 54 - n END AS observed_at,
           CASE WHEN n <> 2 THEN 200 END AS http_status,
           n = 2 AS flagged,
           CASE WHEN n = 2 THEN '["refused"]' ELSE '[]' END AS flags,
           NULL AS redirect_url,
           'text/html' AS media_type,
           'html' AS format,
           45 AS response_time,
           1200 AS byte_length,
           n <> 2 AS has_body,
           CASE WHEN n = 2 THEN NULL WHEN n < 51 THEN 'sha-a' ELSE 'sha-b' END AS content_sha256,
           'https://shop.test/item' AS requested_url,
           'peer-a' AS peer,
           'fleet-a' AS fleet_id,
           'shop.test' AS site,
           'https://shop.test/item' AS url
    FROM generate_series(1, 53) AS t(n)
  ) `;

  const normalize = (row) => row.map((value) => (value === "NULL" ? null : value === "true" ? true : value === "false" ? false : value));
  const firstPage = ask(source + sql.timelineSql("shop.test", "https://shop.test/item", 0)).map((row) =>
    sql.parseTimelineCapture(normalize(row)),
  );
  assert.equal(firstPage.length, 51);
  assert.deepEqual(
    firstPage.slice(0, 3).map(({ id, change }) => [id, change]),
    [
      ["c01", "first"],
      ["c02", "flagged"],
      ["c03", "same"],
    ],
  );
  assert.equal(firstPage[49].change, "changed");

  const secondPage = ask(source + sql.timelineSql("shop.test", "https://shop.test/item", 50)).map((row) =>
    sql.parseTimelineCapture(normalize(row)),
  );
  assert.deepEqual(
    secondPage.map(({ id, change }) => [id, change]),
    [
      ["c51", "same"],
      ["c52", "same"],
      ["c53", "first"],
    ],
  );
});

test("Rows SQL queries scope strictly to named site and capture, truncate text and raw at 500 chars and paginate cleanly", sidecar, (t) => {
  const ask = peer(t);
  const longText = "x".repeat(650);
  const source = `WITH captures(capture_id, site) AS (VALUES ('c1', 'acme.test'), ('c2', 'other.test')),
    documents(capture_id, text, parse_error) AS (VALUES ('c1', '<h1>Hello</h1>', NULL), ('c2', '<p>Other</p>', 'document_malformed')),
    dom AS (
      SELECT 'c1' AS capture_id, n AS node_index, 1 AS depth, 'element' AS kind, 'p' AS name,
             map(['class'], ['copy']) AS attributes, '${longText}' AS text
      FROM generate_series(0, 102) AS t(n)
      UNION ALL
      SELECT 'c2', 0, 0, 'element', 'div', map(['id'], ['other']), 'wrong site'
    ),
    json(capture_id, value_index, parent_index, path, array_indices, kind, raw) AS (VALUES
      ('c1', 0, NULL, '[]', CAST([] AS BIGINT[]), 'object', NULL),
      ('c1', 1, 0, '["price"]', CAST([] AS BIGINT[]), 'number', '42'),
      ('c2', 0, NULL, '[]', CAST([] AS BIGINT[]), 'string', '"nope"')),
    csv(capture_id, row_index, cells, raw) AS (VALUES
      ('c1', 0, ['name', 'price'], 'name,price'),
      ('c1', 1, ['widget', '42'], '${longText}'),
      ('c2', 0, ['other'], 'other')) `;

  assert.deepEqual(ask(source + sql.documentContentSql("acme.test", "c1")), [["<h1>Hello</h1>", "NULL"]]);
  assert.deepEqual(ask(source + sql.rowCountSql("acme.test", "c1", "dom")), [["103"]]);
  assert.deepEqual(ask(source + sql.rowCountSql("acme.test", "c1", "json")), [["2"]]);
  assert.deepEqual(ask(source + sql.rowCountSql("acme.test", "c1", "csv")), [["2"]]);

  const domPage0 = ask(source + sql.domRowsSql("acme.test", "c1", 0, 100));
  assert.equal(domPage0.length, 101);
  assert.equal(domPage0[0][0], "0");
  assert.equal(domPage0[0][5].length, 500);

  const domPage1 = ask(source + sql.domRowsSql("acme.test", "c1", 100, 100));
  assert.deepEqual(
    domPage1.map((row) => row[0]),
    ["100", "101", "102"],
  );

  const jsonRows = ask(source + sql.jsonRowsSql("acme.test", "c1", 0, 100));
  assert.deepEqual(
    jsonRows.map((row) => [row[0], row[2], row[4], row[5]]),
    [
      ["0", "[]", "object", "NULL"],
      ["1", '["price"]', "number", "42"],
    ],
  );

  const csvRows = ask(source + sql.csvRowsSql("acme.test", "c1", 0, 100));
  assert.equal(csvRows.length, 2);
  assert.equal(csvRows[0][0], "0");
  assert.equal(csvRows[1][2].length, 500);

  const draftDom = ask(source + sql.rowsDraftSql("acme.test", "c1", "dom"));
  assert.equal(draftDom.length, 100);
  assert.equal(draftDom[0][5].length, 650);

  const draftJson = ask(source + sql.rowsDraftSql("acme.test", "c1", "json"));
  assert.equal(draftJson.length, 2);

  const draftCsv = ask(source + sql.rowsDraftSql("acme.test", "c1", "csv"));
  assert.equal(draftCsv.length, 2);
  assert.equal(draftCsv[1][2].length, 650);
});
