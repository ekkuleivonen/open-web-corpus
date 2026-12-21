const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

function loadRowsModules(imports = {}) {
  const map = {
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
    ...imports,
  };
  const load = loader(map);
  const resizable = load("@/components/layout/resizable");
  map["./column-widths"] = load("@/components/column-widths");
  map["./resizable"] = resizable;
  map["./layout/resizable"] = resizable;
  map["@/components/layout/resizable"] = resizable;
  map["@/components/data-table"] = load("@/components/data-table");
  for (const name of [
    "history",
    "fetch-now",
    "sql",
    "html-reader",
    "timeline",
    "content-view",
    "links-layout",
    "links-graph",
    "links-view",
    "rows-view",
    "capture-menu",
    "page-view",
  ]) {
    const mod = load(`@/features/browse/${name}`);
    map[`./${name}`] = mod;
    map[`@/features/browse/${name}`] = mod;
  }
  return map;
}

function makeCapture(overrides = {}) {
  return {
    id: "cap-1",
    observedAt: "2026-12-20T10:00:00Z",
    httpStatus: 200,
    flagged: false,
    flags: [],
    redirectUrl: null,
    mediaType: "text/html",
    format: "html",
    responseTime: 110,
    byteLength: 2048,
    hasBody: true,
    contentSha256: "sha-1",
    requestedUrl: "https://acme.example/product",
    peer: "peer-1",
    fleetId: "fleet-1",
    change: "changed",
    ...overrides,
  };
}

function makeHit(overrides = {}) {
  return {
    url: "https://acme.example/product",
    site: "acme.example",
    title: "Acme Product",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 2,
    snippet: "Product overview.",
    ...overrides,
  };
}

async function mountRowsView(t, { hit = makeHit(), capture = makeCapture(), sqlHandler, refreshTick = 0 }) {
  const { window } = new JSDOM("<!doctype html><html><body><main></main></body></html>", {
    url: "http://localhost/",
  });
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;

  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const root = createRoot(document.querySelector("main"));

  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const scope = { generation: 7, networkId: "atlas" };
  const sqlCalls = [];
  const navigations = [];

  const control = {
    sql: async (sql, signal, callScope) => {
      sqlCalls.push({ sql, scope: callScope });
      return sqlHandler(sql, signal, callScope);
    },
  };

  const sessionMap = {
    "@/lib/control": { control },
    "@tanstack/react-router": {
      useNavigate: () => (opts) => {
        navigations.push(opts);
        return Promise.resolve();
      },
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
  };
  const session = loader(sessionMap)("@/app/session");
  session.queryDraft.set(null);

  const modules = loadRowsModules({
    ...sessionMap,
    "@/app/session": session,
  });
  const { RowsView } = modules["@/features/browse/rows-view"];

  const render = (next = {}) =>
    act(async () => {
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(RowsView, {
            scope: next.scope ?? scope,
            hit: next.hit ?? hit,
            capture: next.capture ?? capture,
            refreshTick: next.refreshTick ?? refreshTick,
          }),
        ),
      );
    });

  await render();

  const button = (label) => {
    const match = [...document.querySelectorAll("button")].find(
      (b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label,
    );
    assert.ok(match, `Missing button "${label}" in: ${document.body.textContent}`);
    return match;
  };
  const click = (label) => act(async () => button(label).click());

  return {
    scope,
    sqlCalls,
    navigations,
    queryDraft: session.queryDraft,
    render,
    button,
    click,
    text: () => document.body.textContent,
  };
}

test("Rows SQL builders quote named sites and capture IDs and map formats cleanly", () => {
  const sql = loader({})("@/features/browse/sql");

  assert.equal(sql.rowsTableForFormat("html"), "dom");
  assert.equal(sql.rowsTableForFormat("xml"), "dom");
  assert.equal(sql.rowsTableForFormat("json"), "json");
  assert.equal(sql.rowsTableForFormat("csv"), "csv");
  assert.equal(sql.rowsTableForFormat("tsv"), "csv");
  assert.equal(sql.rowsTableForFormat("unparsed"), null);

  assert.match(
    sql.rowCountSql("acme.example", "cap-'1", "dom"),
    /SELECT count\(\*\) AS total\s+FROM captures c\s+JOIN dom e USING \(capture_id\)\s+WHERE c\.site = 'acme\.example' AND c\.capture_id = 'cap-''1'/,
  );
  assert.match(
    sql.domRowsSql("acme.example", "cap-1", 100),
    /SELECT e\.node_index, e\.depth, e\.kind, e\.name, e\.attributes, substr\(e\.text, 1, 500\) AS text[\s\S]*ORDER BY e\.node_index\s+LIMIT 101 OFFSET 100/,
  );
  assert.match(
    sql.jsonRowsSql("acme.example", "cap-1", 0),
    /SELECT e\.value_index, e\.parent_index, e\.path, e\.array_indices, e\.kind, substr\(e\.raw, 1, 500\) AS raw[\s\S]*ORDER BY e\.value_index\s+LIMIT 101 OFFSET 0/,
  );
  assert.match(
    sql.csvRowsSql("acme.example", "cap-1", 200),
    /SELECT e\.row_index, e\.cells, substr\(e\.raw, 1, 500\) AS raw[\s\S]*ORDER BY e\.row_index\s+LIMIT 101 OFFSET 200/,
  );
  assert.match(sql.rowsDraftSql("acme.example", "cap-1", "dom"), /JOIN dom e USING \(capture_id\)[\s\S]*LIMIT 100/);
  assert.match(sql.rowsDraftSql("acme.example", "cap-1", "json"), /JOIN json e USING \(capture_id\)[\s\S]*LIMIT 100/);
  assert.match(sql.rowsDraftSql("acme.example", "cap-1", "csv"), /JOIN csv e USING \(capture_id\)[\s\S]*LIMIT 100/);
});

test("RowsView shows HTML dom table, embedded json switch, pagination and Open in SQL handoff", async (t) => {
  const sql = loader({})("@/features/browse/sql");
  const hit = makeHit();
  const capture = makeCapture();

  const domPage0 = Array.from({ length: 101 }, (_, i) => [
    i,
    i === 0 ? 0 : 1,
    "element",
    i === 0 ? "html" : "p",
    i === 0 ? "{lang=en}" : "{}",
    `Node text ${i}`,
  ]);
  const domPage1 = [[100, 1, "element", "footer", "{}", "Final node 100"]];
  const jsonRows = [
    [0, null, "[]", "[]", "object", null],
    [1, 0, '["price"]', "[]", "number", "42"],
  ];

  const ui = await mountRowsView(t, {
    hit,
    capture,
    sqlHandler: async (query) => {
      if (query === sql.documentContentSql(hit.site, capture.id)) {
        return { rows: [["<html><body><p>Hello</p></body></html>", null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.rowCountSql(hit.site, capture.id, "dom")) {
        return { rows: [[101]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.rowCountSql(hit.site, capture.id, "json")) {
        return { rows: [[2]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.domRowsSql(hit.site, capture.id, 0, 100)) {
        return { rows: domPage0, coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.domRowsSql(hit.site, capture.id, 100, 100)) {
        return { rows: domPage1, coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.jsonRowsSql(hit.site, capture.id, 0, 100)) {
        return { rows: jsonRows, coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      throw new Error(`Unexpected SQL: ${query}`);
    },
  });

  assert.equal(ui.button("dom 101").getAttribute("aria-selected"), "true");
  assert.equal(ui.button("json 2 embedded").getAttribute("aria-selected"), "false");
  assert.match(ui.text(), /Rows 1–100 of 101/);
  assert.match(ui.text(), /Node text 0/);
  assert.equal(ui.button("Previous").disabled, true);
  assert.equal(ui.button("Next").disabled, false);

  await ui.click("Next");
  assert.match(ui.text(), /Rows 101–101 of 101/);
  assert.match(ui.text(), /Final node 100/);
  assert.equal(ui.button("Previous").disabled, false);
  assert.equal(ui.button("Next").disabled, true);

  await ui.click("Previous");
  assert.match(ui.text(), /Rows 1–100 of 101/);

  await ui.click("json 2 embedded");
  assert.equal(ui.button("json 2 embedded").getAttribute("aria-selected"), "true");
  assert.match(ui.text(), /Rows 1–2 of 2/);
  assert.match(ui.text(), /\["price"\]/);
  assert.match(ui.text(), /42/);

  await ui.click("Open in SQL");
  assert.deepEqual(ui.navigations, [{ to: "/sql" }]);
  assert.deepEqual(ui.queryDraft.get(), {
    sql: sql.rowsDraftSql(hit.site, capture.id, "json"),
    from: "/browse",
    scope: ui.scope,
  });
});

test("RowsView renders standalone JSON and CSV tables with count headers and Open in SQL", async (t) => {
  const sql = loader({})("@/features/browse/sql");
  const jsonHit = makeHit({ url: "https://acme.example/data.json", format: "json" });
  const jsonCap = makeCapture({ id: "cap-json", format: "json", mediaType: "application/json" });

  const ui = await mountRowsView(t, {
    hit: jsonHit,
    capture: jsonCap,
    sqlHandler: async (query) => {
      if (query === sql.documentContentSql(jsonHit.site, jsonCap.id)) {
        return { rows: [['{"a":1}', null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.rowCountSql(jsonHit.site, jsonCap.id, "json")) {
        return { rows: [[2]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.jsonRowsSql(jsonHit.site, jsonCap.id, 0, 100)) {
        return {
          rows: [
            [0, null, "[]", "[]", "object", null],
            [1, 0, '["a"]', "[]", "number", "1"],
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      if (query === sql.documentContentSql("acme.example", "cap-csv")) {
        return { rows: [["k,v\n1,2\n", null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.rowCountSql("acme.example", "cap-csv", "csv")) {
        return { rows: [[2]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (query === sql.csvRowsSql("acme.example", "cap-csv", 0, 100)) {
        return {
          rows: [
            [0, '["k","v"]', "k,v"],
            [1, '["1","2"]', "1,2"],
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      throw new Error(`Unexpected SQL: ${query}`);
    },
  });

  assert.match(ui.text(), /json 2 rows/);
  assert.match(ui.text(), /\["a"\]/);
  assert.equal(document.querySelector('[role="tablist"]'), null);

  await ui.render({
    hit: makeHit({ url: "https://acme.example/table.csv", format: "csv" }),
    capture: makeCapture({ id: "cap-csv", format: "csv", mediaType: "text/csv" }),
  });

  assert.match(ui.text(), /csv 2 rows/);
  assert.match(ui.text(), /k,v/);

  await ui.click("Open in SQL");
  assert.deepEqual(ui.queryDraft.get(), {
    sql: sql.rowsDraftSql("acme.example", "cap-csv", "csv"),
    from: "/browse",
    scope: ui.scope,
  });
});

test("RowsView handles parse_error, unparsed format, and no-body captures clearly without spurious table queries", async (t) => {
  const sql = loader({})("@/features/browse/sql");
  const hit = makeHit({ url: "https://acme.example/broken.xml", format: "xml" });
  const brokenCap = makeCapture({ id: "cap-broken", format: "xml", mediaType: "application/xml" });

  const ui = await mountRowsView(t, {
    hit,
    capture: brokenCap,
    sqlHandler: async (query) => {
      if (query === sql.documentContentSql(hit.site, brokenCap.id)) {
        return { rows: [["<a><b>", "document_malformed"]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      throw new Error(`Unexpected SQL: ${query}`);
    },
  });

  assert.match(ui.text(), /Parse error: document_malformed/);
  assert.match(ui.text(), /The Content tab still shows the kept text\./);
  assert.equal(ui.sqlCalls.length, 1);

  await ui.render({
    hit: makeHit({ url: "https://acme.example/notes.txt", format: "unparsed" }),
    capture: makeCapture({ id: "cap-txt", format: "unparsed", mediaType: "text/plain", hasBody: true }),
  });
  assert.match(ui.text(), /Unparsed format \(text\/plain\) — no indexed parser rows were built/);
  assert.equal(ui.sqlCalls.length, 1);

  await ui.render({
    hit: makeHit({ url: "https://acme.example/moved", format: "unparsed" }),
    capture: makeCapture({
      id: "cap-redir",
      httpStatus: 301,
      redirectUrl: "https://acme.example/new",
      hasBody: false,
      change: "flagged",
    }),
  });
  assert.match(ui.text(), /redirect and kept no response body, so no indexed rows exist/);
  assert.equal(ui.sqlCalls.length, 1);
});

test("RowsView surfaces uncertain coverage and discards partial rows on error with Try again", async (t) => {
  const sql = loader({})("@/features/browse/sql");
  const hit = makeHit();
  const capture = makeCapture({ id: "cap-flaky" });
  let failRows = true;

  const ui = await mountRowsView(t, {
    hit,
    capture,
    sqlHandler: async (query) => {
      if (query === sql.documentContentSql(hit.site, capture.id)) {
        return {
          rows: [["<p>Flaky</p>", null]],
          coverage: "Coverage: 8 of 10 archived captures. 2 awaiting indexing.",
          indexingUncertain: true,
        };
      }
      if (query === sql.rowCountSql(hit.site, capture.id, "dom")) {
        return {
          rows: [[1]],
          coverage: "Coverage: 8 of 10 archived captures. 2 awaiting indexing.",
          indexingUncertain: true,
        };
      }
      if (query === sql.rowCountSql(hit.site, capture.id, "json")) {
        return {
          rows: [[0]],
          coverage: "Coverage: 8 of 10 archived captures. 2 awaiting indexing.",
          indexingUncertain: true,
        };
      }
      if (query === sql.domRowsSql(hit.site, capture.id, 0, 100)) {
        if (failRows) throw new Error("holder stopped mid-stream");
        return {
          rows: [[0, 0, "element", "p", "{}", "Recovered row"]],
          coverage: "Coverage: 8 of 10 archived captures. 2 awaiting indexing.",
          indexingUncertain: true,
        };
      }
      throw new Error(`Unexpected SQL: ${query}`);
    },
  });

  assert.match(ui.text(), /8 of 10 archived captures · 2 captures awaiting indexing/);
  assert.match(ui.text(), /Could not load dom rows.*holder stopped mid-stream/);
  assert.equal(document.querySelector('table[role="grid"]'), null);

  failRows = false;
  await ui.click("Try again");
  assert.ok(document.querySelector('table[role="grid"]'));
  assert.match(ui.text(), /Recovered row/);
  assert.match(ui.text(), /8 of 10 archived captures · 2 captures awaiting indexing/);
});
