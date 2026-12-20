const assert = require("node:assert/strict");
const { test } = require("node:test");
const fs = require("node:fs");
const path = require("node:path");
const load = require("./loader.cjs")({});
const sql = load("@/features/explore/sql");
const { quote } = load("@/lib/sql");

test("the split-holder checks use the desktop’s exact Explore reads and drafts", () => {
  const site = "example.com";
  const statements = [
    sql.siteSql("www.example.com"), sql.suggestionsSql("exam"), sql.linkedSitesSql(site),
    sql.hostsSql(site, 0), sql.branchSql(site, site, "/", 0), sql.historySql(site, "https://example.com/product", 0),
    sql.documentSql(site, "product"), sql.nodesSql(site, "product", "dom", 2, 0),
    sql.nodesSql(site, "product", "json", 0, 0), sql.cellsSql(site, "table.csv", 1, 0),
    sql.matchingSql(site, { tag: "a" }), sql.matchingSql(site, { path: '["price"]' }), sql.matchingSql(site, { column: 2 }),
  ];
  const file = path.join(__dirname, "../../crates/owc/src/replication/tests/sealed/distributed/explore.sql");
  const queries = statements.join(";\n\n") + ";\n";
  if (process.env.OWC_WRITE_ANSWERS) fs.writeFileSync(file, queries);
  assert.equal(fs.readFileSync(file, "utf8"), queries);
});

function peer(t) {
  const owc = require("./peer.cjs")(t);
  return (query) => owc("sql", query).trim().split("\n").slice(1, -1).map((line) => line.trim().split(/\s{2,}/));
}

const sidecar = { skip: !process.env.OWC_TEST_PEER };

test("only destinations with pages compete for 15 places, once per normalised source URL", sidecar, (t) => {
  const ask = peer(t);
  const sites = Array.from({ length: 19 }, (_, i) => `site${String(i).padStart(2, "0")}.test`);
  const links = [
    ...sites.map((site) => `(1, 'www.${site}')`),
    "(1, 'north.test')", "(1, 'a.site18.test')", "(1, 'b.site18.test')", "(2, 'site18.test')",
    "(3, 'site17.test')", "(1, 'ghost.test')", "(3, 'ghost.test')", "(4, 'ghost.test')",
  ];
  const query = (indexed) => `WITH captures AS (SELECT *, 'h' AS host, '/' AS path, capture_id AS observed_at FROM (VALUES
    (1,'north.test','a',false,NULL), (2,'north.test','a',false,NULL),
    (3,'north.test','b',false,NULL), (4,'north.test','c',false,NULL),
    (5,'ghost.test','old',false,NULL), (6,'ghost.test','old',false,'/new'), (7,'ghost.test','failed',true,NULL)
    ${indexed.map((site, i) => `,(${10 + i},${quote(site)},'u${i}',false,NULL)`).join("")})
    AS v(capture_id, site, url, flagged, redirect_url)),
    links(capture_id, target_host) AS (VALUES ${links.join(",")})
    ${sql.linkedSitesSql("north.test")}`;
  assert.deepEqual(ask(query([])), []);
  assert.deepEqual(ask(query([sites[18]])), [[sites[18], "1"]]);
  assert.deepEqual(ask(query([...sites, sites[0]])), [[sites[17], "2"], ...sites.slice(0, 14).map((site) => [site, "1"])]);
});

test("each branch selects only immediate children and keeps overlapping URLs, without treating path characters as wildcards", sidecar, (t) => {
  const ask = peer(t);
  const paths = ["/a_b%/item", "/a_b%/item?x", "/a_b%/item/other", "/a_b%/item/", "/acb%/wrong", "/a_b/other"];
  const rows = paths.map((path, i) => `('${path.split("?")[0]}', '${path}', ${i}, false, NULL)`);
  rows.push("('/a_b%/item','/a_b%/item',10,true,NULL)", "('/a_b%/old','/a_b%/old',11,false,'/new')");
  const source = `WITH captures AS (SELECT *, 'shop.test' AS site, 'shop.test' AS host, capture_id AS observed_at
    FROM (VALUES ${rows.join(",")}) AS x(path,url,capture_id,flagged,redirect_url)) `;
  assert.deepEqual(ask(source + sql.branchSql("shop.test", "shop.test", "/a_b%/", 0)), [
    ["item/", "NULL"], ["NULL", paths[0]], ["NULL", paths[1]],
  ]);
  assert.deepEqual(ask(source + sql.siteSql("www.shop.test")), [["shop.test"]]);
  assert.deepEqual(ask(source + sql.siteSql("shop.test' OR true --")), []);
  for (const query of [sql.siteSql("shop.test"), sql.suggestionsSql("shop"), sql.hostsSql("shop.test", 0),
    sql.historySql("shop.test", "https://shop.test/", 0), sql.documentSql("shop.test", "id"),
    sql.nodesSql("shop.test", "id", "dom", null, 0), sql.nodesSql("shop.test", "id", "json", 3, 0),
    sql.cellsSql("shop.test", "id", 1, 0)]) assert.deepEqual(ask(require("./peer.cjs").empty(query)), []);
});

test("history keeps failed attempts, breaks time ties and compares adjacent hashes across portions", sidecar, (t) => {
  const ask = peer(t);
  const source = `WITH captures AS (SELECT n AS capture_id, CASE WHEN n <= 3 THEN 54 ELSE 54 - n END AS observed_at,
    CASE WHEN n <> 2 THEN 200 END AS http_status, CASE WHEN n = 2 THEN '["refused"]' ELSE '[]' END AS flags,
    NULL AS redirect_url, 'text/html' AS media_type, 'html' AS format, 'fetcher' AS peer, n <> 2 AS has_body,
    CASE WHEN n = 2 THEN NULL WHEN n < 51 THEN 'a' ELSE 'b' END AS content_sha256,
    'shop.test' AS site, '/product' AS url FROM generate_series(1, 53) AS t(n)) `;
  const history = (offset) => ask(source + sql.historySql("shop.test", "/product", offset))
    .map((row) => sql.capture(row.map((value) => value === "NULL" ? null : value)));
  const first = history(0);
  assert.equal(first.length, 51);
  assert.deepEqual(first.slice(0, 3).map(({ id, change }) => [id, change]), [["1", null], ["2", null], ["3", "Unchanged"]]);
  assert.equal(first[1].outcome, "No response");
  assert.equal(first[1].flags, "refused");
  assert.equal(first[0].flags, "");
  assert.equal(first[49].change, "Changed");
  assert.deepEqual(history(50).map(({ id, change }) => [id, change]), [["51", "Unchanged"], ["52", "Unchanged"], ["53", null]]);
});

test("document portions use sibling positions rather than subtree size and preserve row zero and later columns", sidecar, (t) => {
  const ask = peer(t);
  const source = `WITH captures(capture_id, site) AS (VALUES ('id', 'shop.test')),
    dom AS (SELECT 'id' AS capture_id, 1 AS parent_index, n AS sibling_index, 2*n+2 AS node_index,
      2*n+3 AS subtree_end_index, 'element' AS kind, 'img' AS name, map(['src'],[repeat('x', 4096)]) AS attributes,
      'v' AS value FROM generate_series(0,52) AS t(n)),
    csv AS (SELECT 'id' AS capture_id, n AS row_index, ['a','b','c','d','e','f','g','h','i','j','k','l','m'] AS cells
      FROM generate_series(0,52) AS t(n)) `;
  const nodes = ask(source + sql.nodesSql("shop.test", "id", "dom", 1, 50));
  assert.deepEqual(nodes.map((row) => [row[0], row[4]]), [["102", "NULL"], ["104", "NULL"], ["106", "NULL"]]);
  const rows = ask(source + sql.cellsSql("shop.test", "id", 1, 0));
  assert.equal(rows.length, 51);
  assert.deepEqual([rows[0][0], rows[0][1], rows[0].at(-1)], ["0", "13", "l"]);
  assert.deepEqual(ask(source + sql.cellsSql("shop.test", "id", 13, 50)).map((row) => [row[0], row[2]]), [
    ["50", "m"], ["51", "m"], ["52", "m"],
  ]);
});

test("drafts find structure across dates and pages, including array positions and a quoted path, but never another site", sidecar, (t) => {
  const ask = peer(t);
  const site = "citysound.test";
  const path = `["review's",null,null,"rating"]`;
  const run = (structure, table) => ask(`WITH captures(capture_id, site, url, observed_at) AS (VALUES
    (1, 'citysound.test', '/speaker', 1), (2, 'citysound.test', '/speaker', 2),
    (3, 'citysound.test', '/radio', 2), (4, 'north.test', '/speaker', 3)), ${table}
    ${sql.matchingSql(site, structure)}`);
  const prices = run({ path }, `json(capture_id, path, array_indices, raw, value_index) AS (VALUES
    (1, ${quote(path)}, [1,0], '99', 0), (2, ${quote(path)}, [0,2], '129', 0),
    (3, ${quote(path)}, [2,3], '89', 0), (4, ${quote(path)}, [1,0], '129', 0), (3, '[]', [], '129', 1))`);
  assert.deepEqual(prices.map(([url, time, id, , indices, value]) => [url, time, id, indices, value]), [
    ["/speaker", "2", "2", "[0,2]", "129"], ["/radio", "2", "3", "[2,3]", "89"], ["/speaker", "1", "1", "[1,0]", "99"],
  ]);
  assert.deepEqual(run({ column: 2 }, `csv(capture_id, row_index, cells) AS (VALUES
    (1, 0, ['129','Price']), (2, 1, ['129']), (3, 0, ['Radio','89']), (4, 0, ['Speaker','129']))`)
    .map((row) => row.at(-1)), ["89", "Price"]);
  assert.deepEqual(run({ tag: "h1" }, `dom(capture_id, node_index, kind, name, text) AS (VALUES
    (1, 0, 'element', 'h1', 'Radio'), (2, 1, 'element', 'h2', 'Speaker'), (4, 0, 'element', 'h1', 'North'))`)
    .map((row) => row.at(-1)), ["Radio"]);
});
