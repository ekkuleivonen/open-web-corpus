const assert = require("node:assert/strict");
const { test } = require("node:test");
const loader = require("./loader.cjs");
const load = (name, imports = {}) => loader(imports)(`@/${name}`);
const sql = load("features/explore/sql");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryObserver } = require("@tanstack/react-query");
const ui = { "@/components/ui/button": { Button: "button" }, "@/components/ui/input": { Input: "input" }, "./sql": sql };

test("the centre remains a button during discovery and on failure, and a full graph has 15 distinct directed edges", () => {
  const reads = load("features/explore/reads", { ...ui, "@/lib/control": {} });
  const graph = load("features/explore/site-graph", { "./reads": reads, "./site-layout": load("features/explore/site-layout") });
  function show(result) {
    const useRead = (query) => query.includes("destination") ? result
      : { isSuccess: true, data: { rows: [["north.test"]], coverage: "indexing pending" } };
    const { Sites } = load("features/explore/sites", { ...ui, "./reads": { ...reads, useRead }, "./site-graph": graph });
    return renderToStaticMarkup(createElement(Sites, { term: "www.north.test", selected: "site7.test" }));
  }
  for (const state of [{ isPending: true }, { isError: true, error: "missing holder" }]) {
    const html = show(state);
    assert.match(html, /indexing pending/);
    assert.match(html, /aria-label="Open pages on north.test"/);
    assert.match(html, state.isPending ? /Reading linked sites/ : /Linked sites unavailable: missing holder/);
    assert.doesNotMatch(html, /No linked sites/);
  }
  const empty = (indexingUncertain) => show({ isSuccess: true, data: { rows: [], indexingUncertain,
    coverage: indexingUncertain ? "Coverage: 97 of 100 archived captures. 3 awaiting indexing." : "Coverage: 100 of 100 archived captures." } });
  assert.match(empty(false), /No linked sites/);
  assert.match(empty(true), /3 awaiting indexing.*Check indexing/);
  assert.doesNotMatch(empty(true), /No linked sites/);
  const rows = Array.from({ length: 15 }, (_, i) => [`site${i}.test`, i ? 15 - i : 123456]);
  const full = show({ isSuccess: true, data: { rows, coverage: "published views" } });
  assert.equal(full.match(/<input /g).length, 1);
  assert.equal(full.match(/aria-label="Open pages on /g).length, 16);
  const fragment = require("jsdom").JSDOM.fragment(full);
  assert.equal(fragment.querySelector('button[aria-label="Open pages on north.test"]').textContent, "north.test");
  const arrows = fragment.querySelectorAll("g:has(line[marker-end])");
  assert.deepEqual(Array.from(arrows, (arrow) => arrow.querySelector("text").textContent),
    ["123K", ...rows.slice(1).map(([, sources]) => String(sources))]);
  assert.match(full, /site0.test · Linked from 123,456 URLs on north.test/);
  assert.match(full, /aria-label="Open pages on site7.test" aria-pressed="true"/);
  assert.doesNotMatch(full, /Previous|Next/);
});

test("an obsolete search, branch or network cannot supply rows to the next lookup", async () => {
  const calls = [];
  const control = { sql: (query, signal, scope) => new Promise((resolve) => calls.push({ query, signal, scope, resolve })) };
  const { read } = load("features/explore/reads", { ...ui, "@/lib/control": { control } });
  const client = new QueryClient();
  const scope = { generation: 4, networkId: "north" };
  const next = { generation: 5, networkId: "south" };
  const observer = new QueryObserver(client, read(scope, 1, sql.siteSql("north.test")));
  const stop = observer.subscribe(() => {});
  try {
    const pages = sql.hostsSql("citysound.test", 0);
    const last = read(next, 2, pages);
    for (const options of [read(scope, 2, sql.siteSql("north.test")), read(scope, 2, pages), last]) {
      const before = calls.at(-1);
      observer.setOptions(options);
      assert.ok(before.signal.aborted);
      assert.equal(observer.getCurrentResult().data, undefined);
    }
    assert.deepEqual(calls.at(-1).scope, next);
    calls.at(-1).resolve({ rows: [["new"]] });
    await client.fetchQuery(last);
    for (const call of calls.slice(0, -1)) call.resolve({ rows: [["old"]] });
    await Promise.resolve();
    assert.deepEqual(observer.getCurrentResult().data.rows, [["new"]]);
  } finally {
    stop();
    client.clear();
  }
});

test("a captured tag, attributes and JSON strings are text and the actual nested array position stays visible", () => {
  const { Node } = load("features/explore/elements", {
    ...ui, "./reads": {}, "@/app/session": {}, "@/components/layout/screen": {},
  });
  const render = (tree, row) => renderToStaticMarkup(createElement(Node, { tree, row, parent: 0 }));
  const img = render("dom", [1, "element", "img", 1, '{"src":"https://bad.test/","onerror":"run()"}', null]);
  const text = render("dom", [2, "text", null, 2, null, "<script>run()</script>"]);
  const item = render("json", [8, "string", '["reviews",null,null]', "[4,2]", null, '"<iframe>"']);
  const { JSDOM } = require("jsdom");
  const tree = JSDOM.fragment(img + text + item);
  assert.equal(tree.querySelector("button").textContent, '<img src="https://bad.test/" onerror="run()">');
  assert.equal(tree.querySelector("img, script, iframe, a, [src], [href], [onerror]"), null);
  assert.match(tree.textContent, /<script>run\(\)<\/script>.*\[2\].*<iframe>/);
  assert.match(render("dom", [1, "element", "img", 1, null, null]), /Large attributes omitted/);
  const long = JSDOM.fragment(render("dom", [2, "text", null, 2, null, "ä".repeat(2047) + "🌊!"]));
  assert.equal(long.textContent, "text " + "ä".repeat(2047) + "🌊…");
});

test("opening a draft cancels the earlier run and never attaches its late answer or starts the new SQL", async () => {
  const calls = [];
  const control = { sql: (query, signal) => new Promise((resolve) => calls.push({ query, signal, resolve })) };
  const run = load("features/query/run", { "@/lib/control": { control } });
  let destination;
  const { useOpenQuery, queryDraft } = load("app/session", {
    "@/features/query/run": run, "@tanstack/react-router": { useNavigate: () => ({ to }) => { destination = to; } },
  });
  run.runQuery("SELECT 1");
  const draft = sql.matchingSql("citysound.test", { path: '["product","price"]' });
  const scope = { generation: 9, networkId: "retail" };
  useOpenQuery("/explore", scope)(draft);
  assert.equal(destination, "/query");
  assert.equal(calls.length, 1);
  assert.ok(calls[0].signal.aborted);
  calls[0].resolve({ rows: [[1]] });
  await Promise.resolve();
  assert.equal(run.queryRun.get().status, "idle");
  assert.deepEqual(queryDraft.get(), { sql: draft, from: "/explore", scope });
});

test("settled site targets, long names and source counts fit at the narrowest, launch and wide sizes", () => {
  const { siteLayout } = load("features/explore/site-layout");
  for (const [width, height] of [[350, 502], [544, 458], [886, 488], [1226, 728]]) {
    for (const size of [0, 1, 14, 15]) {
      const layout = siteLayout(Array.from({ length: size }, (_, i) => 500 - 30 * i), width, height, false);
      const boxes = [];
      function box(site, x, y, w, h) {
        assert.ok(x >= w && x + w <= width && y >= h && y + h <= height);
        for (const other of boxes) {
          if (site === other.site) continue;
          assert.ok(Math.abs(x - other.x) >= w + other.w || Math.abs(y - other.y) >= h + other.h);
        }
        boxes.push({ site, x, y, w, h });
      }
      const positions = layout.tick(0, true);
      positions.forEach(({ x, y, labelWidth }, i) => {
        const { radius, above } = layout.points[i];
        box(i, x, y, i ? 22 : radius, i ? 22 : radius);
        if (i) box(i, x, y + (above ? -1 : 1) * (radius + 14), labelWidth / 2, 9);
        if (i > 1) assert.ok(radius < layout.points[i - 1].radius);
      });
      assert.deepEqual(layout.tick(1800).map((p) => p.labelWidth), positions.map((p) => p.labelWidth));
      positions.slice(1).forEach(({ sources }, i) => {
        assert.ok(sources);
        box(`arrow ${i}`, sources.x, sources.y, 15, 7);
      });
    }
  }
});
