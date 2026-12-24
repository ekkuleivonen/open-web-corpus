const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

function loadVisualModules(overrides = {}) {
  const map = { "@/lib/control": { control: {} }, ...overrides };
  const load = loader(map);
  const resizable = load("@/components/layout/resizable");
  map["./column-widths"] = load("@/components/column-widths");
  map["./resizable"] = resizable;
  map["./layout/resizable"] = resizable;
  map["@/components/layout/resizable"] = resizable;
  map["@/components/data-table"] = load("@/components/data-table");
  map["@/components/world-map"] = load("@/components/world-map");
  const visualSpec = load("@/features/agent/visual-spec");
  map["./visual-spec"] = visualSpec;
  map["@/features/agent/visual-spec"] = visualSpec;
  const visualCard = load("@/features/agent/visual-card");
  return {
    visualSpec,
    worldMap: map["@/components/world-map"],
    visualCard,
  };
}

function setupDom(t) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.MutationObserver = window.MutationObserver;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient();
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.MutationObserver;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });
  return {
    window,
    client,
    render: (element) => act(async () => root.render(createElement(QueryClientProvider, { client }, element))),
  };
}

test("parseVisualizeOutput parses chart, map, and table payloads and rejects invalid inputs", () => {
  const { visualSpec } = loadVisualModules();
  const { parseVisualizeOutput } = visualSpec;

  const chartPayload = {
    title: "Pages by site",
    kind: "chart",
    sql: "SELECT site, COUNT(*) AS pages FROM pages GROUP BY site",
    spec: { mark: "bar", encoding: { x: { field: "site" }, y: { field: "pages", type: "quantitative" } } },
    columns: ["site", "pages"],
    total_rows: 2,
    sample_rows: [["example.com", 12]],
    elapsed_ms: 42,
    coverage: {
      kind: "collection",
      summary: "2 of 2 expected replies answered. 12 ready of 12 archived captures.",
      answered: 2,
      expected: 2,
      missing_sites: [],
      ready_captures: 12,
      archived_captures: 12,
      awaiting_indexing: 0,
    },
  };
  const parsedChart = parseVisualizeOutput(JSON.stringify(chartPayload));
  assert.ok(parsedChart !== null);
  assert.equal(parsedChart.kind, "chart");
  assert.equal(parsedChart.title, "Pages by site");
  assert.equal(parsedChart.total_rows, 2);
  assert.deepEqual(parsedChart.columns, ["site", "pages"]);

  const parsedMap = parseVisualizeOutput({
    title: "Sites by country",
    kind: "map",
    sql: "SELECT country, COUNT(*) AS n FROM sites GROUP BY country",
    spec: { country_column: "country", value_column: "n", label_column: "name", unit: "sites" },
    columns: ["country", "n", "name"],
    total_rows: 3,
    sample_rows: [["DE", 10, "Germany"]],
    elapsed_ms: 15,
    coverage: { kind: "local", summary: "No collection data read." },
  });
  assert.ok(parsedMap !== null);
  assert.equal(parsedMap.kind, "map");
  assert.equal(parsedMap.spec.country_column, "country");
  assert.equal(parsedMap.spec.value_column, "n");
  assert.equal(parsedMap.spec.unit, "sites");

  const parsedTable = parseVisualizeOutput({
    title: "Captured evidence",
    kind: "table",
    sql: "SELECT url, title FROM pages LIMIT 10",
    spec: { url_column: "url" },
    columns: ["url", "title"],
    total_rows: 1,
    sample_rows: [["https://example.com/", "Example"]],
    elapsed_ms: 7,
  });
  assert.ok(parsedTable !== null);
  assert.equal(parsedTable.kind, "table");
  assert.equal(parsedTable.spec.url_column, "url");

  const parsedBareTable = parseVisualizeOutput({
    title: "Minimal table",
    kind: "table",
    sql: "SELECT 1 AS n",
  });
  assert.ok(parsedBareTable !== null);
  assert.deepEqual(parsedBareTable.spec, {});

  assert.equal(parseVisualizeOutput("not json"), null);
  assert.equal(parseVisualizeOutput(null), null);
  assert.equal(parseVisualizeOutput({ title: "", kind: "table", sql: "SELECT 1" }), null);
  assert.equal(parseVisualizeOutput({ title: "Bad kind", kind: "pie", sql: "SELECT 1", spec: {} }), null);
  assert.equal(parseVisualizeOutput({ title: "No mark", kind: "chart", sql: "SELECT 1", spec: { encoding: {} } }), null);
  assert.equal(parseVisualizeOutput({ title: "Bad map", kind: "map", sql: "SELECT 1", spec: { country_column: "c" } }), null);
  assert.equal(parseVisualizeOutput({ title: "Bad table spec", kind: "table", sql: "SELECT 1", spec: "bad" }), null);
});

test("buildVegaLiteSpec rejects url keys, strips inline data, injects SQL rows, and themes light and dark modes", () => {
  const { visualSpec } = loadVisualModules();
  const { buildVegaLiteSpec, rowsToObjects, detectUrlColumn } = visualSpec;

  const rows = rowsToObjects({
    columns: ["site", "pages"],
    rows: [
      ["example.com", 42],
      ["news.test", 19],
    ],
  });
  assert.deepEqual(rows, [
    { site: "example.com", pages: 42 },
    { site: "news.test", pages: 19 },
  ]);

  assert.throws(
    () => buildVegaLiteSpec({ mark: "bar", data: { url: "https://evil.test/data.json" } }, rows, false),
    /url/i,
  );
  assert.throws(
    () => buildVegaLiteSpec({ layer: [{ mark: "line", data: { URL: "https://evil.test/x.csv" } }] }, rows, false),
    /url/i,
  );
  assert.throws(
    () =>
      buildVegaLiteSpec(
        {
          mark: "bar",
          transform: [{ lookup: "id", from: { data: { url: "https://evil.test/lookup.json" }, key: "id" } }],
        },
        rows,
        false,
      ),
    /url/i,
  );

  const rawSpec = {
    mark: "bar",
    data: { values: [{ site: "spoofed.test", pages: 999 }] },
    datasets: { extra: [{ site: "spoofed.test", pages: 999 }] },
    encoding: { x: { field: "site" }, y: { field: "pages", type: "quantitative" } },
  };
  const light = buildVegaLiteSpec(rawSpec, rows, false);
  assert.deepEqual(light.data, { values: rows });
  assert.equal("datasets" in light, false);
  assert.equal(light.width, "container");
  assert.equal(light.height, 240);
  assert.equal(light.background, "transparent");
  assert.equal(light.config.axis.labelColor, "#59595f");
  assert.equal(light.config.axisX.labelAngle, 0);
  assert.equal(light.config.axisX.labelLimit, 120);
  assert.deepEqual(light.config.range.category, ["#121214"]);
  const series = (values) => buildVegaLiteSpec(
    { mark: "line", encoding: { color: { field: "site" } } }, values.map((site) => ({ site })), false,
  ).config.range.category;
  assert.equal(new Set(series(["a", "b", "c", "d", "a"])).size, 4);
  assert.equal(series(["a", "b", "c", "d", "e"]).length, 8);
  assert.equal(light.config.scale.bandPaddingInner, 0.3);
  assert.equal(rawSpec.data.values[0].site, "spoofed.test");

  const darkTall = buildVegaLiteSpec(
    { mark: "line", height: 320, config: { axisX: { labelAngle: -30 } } },
    rows,
    true,
  );
  assert.equal(darkTall.height, 320);
  assert.equal(darkTall.config.axis.labelColor, "#afafaf");
  assert.equal(darkTall.config.axis.titleColor, "#f5f5f5");
  assert.equal(darkTall.config.axisX.labelAngle, -30);
  assert.equal(darkTall.config.axisX.labelLimit, 120);

  assert.equal(detectUrlColumn(["title", "page_url", "count"], [["Hi", "https://example.com/a", 3]]), 1);
  assert.equal(detectUrlColumn(["title", "target"], [["Hi", "https://example.com/b"]], "target"), 1);
  assert.equal(detectUrlColumn(["title", "target"], [["Hi", "javascript:alert(1)"]]), null);
});

test("side-by-side charts are split so simple bars become tiles, and fixed colours give way to the app's own", () => {
  const { visualSpec } = loadVisualModules();
  const { barMeasure } = loader({})("@/features/agent/chart-tiles");
  const bars = { mark: { type: "bar", color: "#4c78a8", height: 20 }, encoding: { y: { field: "site" }, x: { field: "pages", type: "quantitative" }, color: { value: "blue" } } };
  const range = { mark: "bar", encoding: { y: { field: "site", axis: null }, x: { field: "newest", type: "quantitative" }, x2: { field: "oldest" }, color: { field: "site" } } };
  const parts = visualSpec.chartParts({ transform: [{ filter: "datum.pages > 0" }], title: "Both", hconcat: [bars, { vconcat: [range] }] });

  assert.equal(parts.length, 2);
  assert.deepEqual(parts[0].mark, { type: "bar", height: 20 });
  assert.equal("color" in parts[0].encoding, false);
  assert.ok(barMeasure(parts[0]));
  assert.deepEqual(parts[1].encoding.color, { field: "site" });
  assert.deepEqual(parts[1].encoding.y, { field: "site" });
  assert.ok(parts.every((part) => part.transform.length === 1 && !("title" in part)));

  const [layered] = visualSpec.chartParts({ layer: [{ mark: { type: "rule", color: "teal" } }, { mark: { type: "text", color: "white" } }] });
  assert.deepEqual(layered.layer, [{ mark: { type: "rule" } }, { mark: { type: "text", color: "white" } }]);

  const linked = { hconcat: [{ ...bars, params: [{ name: "pick", select: "point" }] }, range] };
  assert.equal(visualSpec.chartParts(linked).length, 1);
  assert.equal(visualSpec.chartParts(linked)[0].hconcat.length, 2);
});

test("WorldMap gives every mapped country its own tiles, selects the smallest and tells zero from missing readings", async (t) => {
  const { render } = setupDom(t);
  const { worldMap } = loadVisualModules();
  const { WorldMap } = worldMap;
  const world = require("../src/features/network/world.json");
  const mapped = Object.keys(world).filter((code) => world[code][1].length);
  assert.deepEqual(Object.keys(world).filter((code) => !mapped.includes(code)), ["AQ", "BV", "GI", "UM"]);
  const tiles = mapped.flatMap((code) => world[code][1]);
  assert.equal(new Set(tiles).size, tiles.length);

  const selected = [];
  const map = (values, chosen) => render(createElement(WorldMap, {
    values, selected: chosen, onSelect: (code) => selected.push(code), ariaLabel: "Sample world map",
  }));
  const country = (code) => document.querySelector(`[data-country='${code}']`);
  await map(new Map(mapped.map((code) => [code, 1])), "");
  await act(async () => {
    for (const code of mapped) country(code).dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
  });
  assert.deepEqual(selected, mapped);

  await map(new Map([["DE", 42], ["FI", 7], ["VA", 0.1], ["SE", 0], ["NO", null]]), "DE");
  assert.equal(document.querySelector("svg[role='img']").getAttribute("aria-label"), "Sample world map");
  assert.deepEqual(["DE", "FI", "VA", "SE", "NO", "FR"].map((code) => country(code).dataset.shade), ["4", "2", "1", "0", "none", "none"]);
  assert.deepEqual([...document.querySelectorAll("[data-selected='true']")].map((g) => g.dataset.country), ["DE"]);
  assert.match(country("DE").textContent, /Germany · 42/);
  assert.match(country("FR").textContent, /France · No data/);
  await act(async () => country("FR").dispatchEvent(new window.MouseEvent("click", { bubbles: true })));
  assert.equal(selected.length, mapped.length);
  assert.match(document.body.textContent, /Faint: no reading.*0.*42/);
});

test("VisualCard renders charts, toggles Chart and Table, refreshes, opens SQL, and reports partial coverage", async (t) => {
  const { render } = setupDom(t);
  const sqlCalls = [];
  let responseIndex = 0;
  const responses = [
    {
      indexingUncertain: false,
      coverage: "2 of 2 expected replies answered. 10 ready of 10 archived captures.",
      columns: ["site", "pages"],
      rows: [
        ["example.com", 10],
        ["news.test", 4],
      ],
      elapsedMs: 18,
    },
    {
      indexingUncertain: true,
      coverage: "1 of 2 expected replies answered. Missing sites: news.test. 8 ready of 10 archived captures.",
      columns: ["site", "pages"],
      rows: [["example.com", 12]],
      elapsedMs: 25,
    },
  ];
  const control = {
    sql: async (query, _signal, scope) => {
      sqlCalls.push({ query, scope });
      return responses[Math.min(responseIndex++, responses.length - 1)];
    },
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard } = visualCard;

  const openedSql = [];
  const resolved = [];
  const renderedCharts = [];
  const scope = { generation: 1, networkId: "net-1" };
  const visual = {
    title: "Pages per site",
    kind: "chart",
    sql: "SELECT site, COUNT(*) AS pages FROM pages GROUP BY site",
    spec: { mark: "bar", encoding: { x: { field: "site" }, y: { field: "pages", type: "quantitative" } } },
    columns: ["site", "pages"],
    total_rows: 2,
    sample_rows: [],
    elapsed_ms: 10,
  };

  await render(
    createElement(VisualCard, {
      visual,
      scope,
      sqlNumber: 3,
      onOpenSql: (sql) => openedSql.push(sql),
      onOpenUrl: () => {},
      onResolved: (summary) => resolved.push(summary),
      chartRenderer: ({ spec, rows }) => {
        renderedCharts.push({ spec, rows });
        return createElement("div", { "data-testid": "mock-chart" }, `Chart:${rows.length}:${spec.height}`);
      },
    }),
  );

  assert.equal(sqlCalls.length, 1);
  assert.deepEqual(sqlCalls[0], { query: visual.sql, scope });
  assert.equal(document.querySelector("[data-testid='mock-chart']")?.textContent, "Chart:2:240");
  assert.match(document.body.textContent, /SQL #3.*2 rows.*10\/10.*2\/2 peers/);
  assert.equal(resolved.length, 1);
  assert.deepEqual(resolved[0], {
    rows: 2,
    coverage: "2 of 2 expected replies answered. 10 ready of 10 archived captures.",
    uncertain: false,
  });

  const expandBtn = document.querySelector("button[aria-label='Expand visualisation']");
  assert.ok(expandBtn !== null);
  await act(async () => expandBtn.click());
  assert.equal(document.querySelector("[data-testid='mock-chart']")?.textContent, "Chart:2:420");

  const tableBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Table");
  assert.ok(tableBtn !== null);
  await act(async () => tableBtn.click());
  assert.ok(document.querySelector("[data-testid='mock-chart']") === null);
  assert.match(document.querySelector("table[role='grid']")?.textContent ?? "", /example\.com.*10.*news\.test.*4/);

  const chartBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Chart");
  await act(async () => chartBtn.click());
  assert.equal(document.querySelector("[data-testid='mock-chart']")?.textContent, "Chart:2:420");

  const refreshBtn = document.querySelector("button[aria-label='Refresh visualisation']");
  assert.ok(refreshBtn !== null);
  await act(async () => refreshBtn.click());
  assert.equal(sqlCalls.length, 2);
  assert.match(document.body.textContent, /Partial.*8\/10.*1\/2 peers.*missing news\.test/);
  assert.equal(resolved.at(-1)?.uncertain, true);

  const sqlBtn = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "SQL");
  assert.ok(sqlBtn !== null);
  await act(async () => sqlBtn.click());
  assert.deepEqual(openedSql, [visual.sql]);
});

test("VisualCard maps countries, filters selected country rows in table, and notes unmapped codes", async (t) => {
  const { render } = setupDom(t);
  const control = {
    sql: async () => ({
      indexingUncertain: false,
      coverage: "1 of 1 expected replies answered. 4 ready of 4 archived captures.",
      columns: ["country", "captures", "url"],
      rows: [
        ["de", 30, "https://berlin.example/a"],
        ["DE", 12, "https://munich.example/b"],
        ["FI", 5, "https://helsinki.example/c"],
        ["ZZ", 2, "https://unknown.example/d"],
      ],
      elapsedMs: 11,
    }),
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard } = visualCard;

  const openedUrls = [];
  await render(
    createElement(VisualCard, {
      visual: {
        title: "Captures by country",
        kind: "map",
        sql: "SELECT country, captures, url FROM country_stats",
        spec: { country_column: "country", value_column: "captures", unit: "captures" },
        columns: ["country", "captures", "url"],
        total_rows: 4,
        sample_rows: [],
        elapsed_ms: 11,
      },
      scope: { generation: 1, networkId: "net-1" },
      onOpenSql: () => {},
      onOpenUrl: (url) => openedUrls.push(url),
    }),
  );

  assert.match(document.body.textContent, /1 row with unmapped or unknown country codes not shown on the map/);
  assert.match(document.body.textContent, /Faint: no reading · Map: Natural Earth/);

  const dePath = document.querySelector("[data-country='DE']");
  assert.ok(dePath !== null);
  await act(async () => {
    dePath.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
  });
  assert.match(document.body.textContent, /Selected: Germany · 42 captures/);

  const showRowsBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Show rows in table");
  assert.ok(showRowsBtn !== null);
  await act(async () => showRowsBtn.click());

  const tableText = document.querySelector("table[role='grid']")?.textContent ?? "";
  assert.match(tableText, /berlin\.example\/a/);
  assert.match(tableText, /munich\.example\/b/);
  assert.doesNotMatch(tableText, /helsinki\.example\/c/);

  const browseBtn = document.querySelector('button[aria-label="Browse https://berlin.example/a"]');
  assert.ok(browseBtn !== null);
  assert.equal(browseBtn.textContent.trim(), "berlin.example/a");
  await act(async () => browseBtn.click());
  assert.deepEqual(openedUrls, ["https://berlin.example/a"]);

  const clearFilterBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Clear filter");
  assert.ok(clearFilterBtn !== null);
  await act(async () => clearFilterBtn.click());
  assert.match(document.querySelector("table[role='grid']")?.textContent ?? "", /helsinki\.example\/c/);
});

test("VisualCard renders evidence table with clickable Browse actions and handles uncertain empty results", async (t) => {
  const { render } = setupDom(t);
  let emptyUncertain = false;
  const control = {
    sql: async () =>
      emptyUncertain
        ? {
            indexingUncertain: true,
            coverage: "1 of 2 expected replies answered. 3 ready of 10 archived captures.",
            columns: ["url", "title"],
            rows: [],
            elapsedMs: 9,
          }
        : {
            indexingUncertain: false,
            coverage: "2 of 2 expected replies answered. 2 ready of 2 archived captures.",
            columns: ["evidence_url", "title"],
            rows: [
              ["https://alpha.test/page", "Alpha"],
              ["https://beta.test/page", "Beta"],
            ],
            elapsedMs: 9,
          },
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard } = visualCard;

  const openedUrls = [];
  await render(
    createElement(VisualCard, {
      visual: {
        title: "Evidence pages",
        kind: "table",
        sql: "SELECT evidence_url, title FROM pages",
        spec: { url_column: "evidence_url" },
        columns: ["evidence_url", "title"],
        total_rows: 2,
        sample_rows: [],
        elapsed_ms: 9,
      },
      scope: { generation: 1, networkId: "net-1" },
      sqlNumber: 1,
      onOpenSql: () => {},
      onOpenUrl: (url) => openedUrls.push(url),
    }),
  );

  const urlButton = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "beta.test/page");
  assert.ok(urlButton !== null);
  assert.equal(urlButton.getAttribute("title"), "https://beta.test/page");
  assert.equal(urlButton.getAttribute("aria-label"), "Browse https://beta.test/page");
  await act(async () => urlButton.click());
  assert.deepEqual(openedUrls, ["https://beta.test/page"]);

  emptyUncertain = true;
  const refreshBtn = document.querySelector("button[aria-label='Refresh visualisation']");
  await act(async () => refreshBtn.click());
  assert.match(document.body.textContent, /Indexing is still catching up/);
  assert.match(document.body.textContent, /Partial.*3\/10.*1\/2 peers/);
});

test("VisualCard disables external Vega loaders and falls back cleanly on unsafe chart specs and SQL errors", async (t) => {
  const { render } = setupDom(t);
  let failSql = true;
  const control = {
    sql: async () => {
      if (failSql) throw new Error("Peer temporarily unreachable");
      return {
        indexingUncertain: false,
        coverage: "1 of 1 expected replies answered.",
        columns: ["x", "y"],
        rows: [["a", 1]],
        elapsedMs: 5,
      };
    },
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard, VEGA_EMBED_OPTIONS } = visualCard;

  assert.equal(VEGA_EMBED_OPTIONS.mode, "vega-lite");
  assert.equal(VEGA_EMBED_OPTIONS.actions, false);
  assert.equal(VEGA_EMBED_OPTIONS.renderer, "svg");
  assert.equal(VEGA_EMBED_OPTIONS.ast, true);
  await assert.rejects(() => VEGA_EMBED_OPTIONS.loader.load("https://evil.test/x"), /External loading is disabled/);
  await assert.rejects(() => VEGA_EMBED_OPTIONS.loader.http("https://evil.test/x", {}), /External loading is disabled/);
  await assert.rejects(() => VEGA_EMBED_OPTIONS.loader.file("/etc/passwd"), /External loading is disabled/);
  await assert.rejects(
    () => VEGA_EMBED_OPTIONS.loader.sanitize("https://evil.test/x", { context: "data" }),
    /External loading is disabled/,
  );

  await render(
    createElement(VisualCard, {
      visual: {
        title: "Unsafe chart",
        kind: "chart",
        sql: "SELECT x, y FROM t",
        spec: { mark: "bar", data: { url: "https://evil.test/data.json" } },
        columns: ["x", "y"],
        total_rows: 1,
        sample_rows: [],
        elapsed_ms: 5,
      },
      scope: { generation: 1, networkId: "net-1" },
      onOpenSql: () => {},
      onOpenUrl: () => {},
    }),
  );

  assert.match(document.querySelector("[role='alert']")?.textContent ?? "", /Peer temporarily unreachable/);

  failSql = false;
  const retryBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Retry");
  assert.ok(retryBtn !== null);
  await act(async () => retryBtn.click());

  assert.match(document.querySelector("[role='alert']")?.textContent ?? "", /Could not render chart.*url/i);

  const viewTableBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "View table");
  assert.ok(viewTableBtn !== null);
  await act(async () => viewTableBtn.click());
  assert.match(document.querySelector("table[role='grid']")?.textContent ?? "", /a.*1/);
});

test("VisualCard reserves chart loading height, expands URL cells, and restricts monospace to numeric and URL columns", async (t) => {
  const { render } = setupDom(t);
  let resolveSql;
  const control = {
    sql: () =>
      new Promise((resolve) => {
        resolveSql = resolve;
      }),
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard } = visualCard;

  await render(
    createElement(VisualCard, {
      visual: {
        title: "Pending chart",
        kind: "chart",
        sql: "SELECT site, pages FROM stats",
        spec: { mark: "bar" },
        columns: ["site", "pages"],
        total_rows: 1,
        sample_rows: [],
        elapsed_ms: 5,
      },
      scope: { generation: 1, networkId: "net-1" },
      onOpenSql: () => {},
      onOpenUrl: () => {},
    }),
  );

  const loadingStatus = document.querySelector('[role="status"]');
  assert.ok(loadingStatus !== null);
  assert.match(loadingStatus.getAttribute("class") ?? "", /min-h-\[260px\]/);

  await act(async () => {
    resolveSql({
      indexingUncertain: false,
      coverage: "1 of 1 expected replies answered.",
      columns: ["company", "url", "pages"],
      rows: [["Acme Corp", "https://very-long-site.example/path/to/evidence/page", 42]],
      elapsedMs: 5,
    });
  });

  const tableBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Table");
  assert.ok(tableBtn !== null);
  await act(async () => tableBtn.click());

  const cells = [...document.querySelectorAll("table[role='grid'] tbody td")];
  assert.equal(cells.length, 3);
  assert.doesNotMatch(cells[0].getAttribute("class") ?? "", /font-mono/);
  assert.match(cells[1].getAttribute("class") ?? "", /font-mono/);
  assert.match(cells[1].getAttribute("class") ?? "", /w-full/);
  assert.match(cells[2].getAttribute("class") ?? "", /font-mono/);
});

test("VisualCard renders Vega-Lite charts without dynamic code evaluation under strict CSP", () => {
  const { visualSpec, visualCard } = loadVisualModules();
  const { buildVegaLiteSpec } = visualSpec;
  const { VEGA_EMBED_OPTIONS } = visualCard;

  const spec = buildVegaLiteSpec(
    {
      mark: { type: "bar", tooltip: true },
      usermeta: { embedOptions: { ast: false } },
      encoding: {
        x: { field: "category", type: "nominal", sort: "-y" },
        y: { field: "avg_price", type: "quantitative" },
      },
    },
    [
      { category: "Travel", avg_price: 39.79 },
      { category: "Mystery", avg_price: 31.72 },
    ],
    true,
  );

  const serializableOptions = Object.fromEntries(
    Object.entries(VEGA_EMBED_OPTIONS).filter(([, value]) => typeof value !== "function" && (typeof value !== "object" || value === null)),
  );

  const script = `
import { JSDOM } from "jsdom";
import embed from "vega-embed";

const { spec, options } = JSON.parse(process.argv[1]);
const dom = new JSDOM("<!doctype html><html><head></head><body><div id='vis'></div></body></html>");
for (const key of ["window", "document", "ShadowRoot", "Node", "Element", "HTMLElement", "SVGElement", "CSSStyleSheet", "getComputedStyle"]) {
  globalThis[key] = dom.window[key];
}

const el = dom.window.document.getElementById("vis");
const disabledLoader = {
  load: () => Promise.reject(new Error("External loading is disabled")),
  sanitize: () => Promise.reject(new Error("External loading is disabled")),
  http: () => Promise.reject(new Error("External loading is disabled")),
  file: () => Promise.reject(new Error("External loading is disabled")),
};
const result = await embed(el, spec, { ...options, loader: disabledLoader });
const svgCount = el.querySelectorAll("svg").length;
result.finalize();
process.stdout.write(JSON.stringify({ svgCount }));
`;

  const raw = execFileSync(
    process.execPath,
    ["--disallow-code-generation-from-strings", "--input-type=module", "-e", script, JSON.stringify({ spec, options: serializableOptions })],
    {
      cwd: path.join(__dirname, ".."),
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  const parsed = JSON.parse(raw);
  assert.equal(parsed.svgCount, 1);
});

test("Agent bars become tiles that keep Vega's values, survive resizing and leave unsuitable charts alone", async (t) => {
  setupDom(t);
  for (const name of ["Node", "Element", "HTMLElement", "SVGElement", "ShadowRoot", "CSSStyleSheet", "getComputedStyle"]) {
    const before = global[name];
    global[name] = window[name];
    t.after(() => { global[name] = before; });
  }
  const { default: embed } = await import("vega-embed");
  const { visualSpec, visualCard } = loadVisualModules();
  const { barMeasure, drawTiles, fitCounts } = loader({})("@/features/agent/chart-tiles");
  const finalizers = [];
  async function chart(spec, rows) {
    const target = document.createElement("div");
    document.body.append(target);
    const built = { ...visualSpec.buildVegaLiteSpec(spec, rows, false), width: 260 };
    const { view, finalize } = await embed(target, built, visualCard.VEGA_EMBED_OPTIONS);
    finalizers.push(finalize);
    const measure = barMeasure(built);
    if (measure) await fitCounts(view, built, measure);
    const draw = () => measure && drawTiles(view, target, measure, "#121214");
    const lit = () => [...target.querySelectorAll("[data-lit]")].map((bar) => [Number(bar.dataset.lit), bar.__data__.datum]);
    return { target, view, draw, lit };
  }
  const encoding = { y: { field: "site", type: "nominal", sort: null }, x: { field: "pages", type: "quantitative", title: "Pages" } };
  const sites = [["a", 1240], ["b", 610], ["c", 3], ["d", 0]].map(([site, pages]) => ({ site, pages }));

  const across = await chart({ mark: "bar", encoding }, sites);
  assert.match(across.draw(), /^Each column of tiles = 50 \(Pages\)$/);
  assert.deepEqual(across.lit().map(([count, row]) => [count, row.pages]), [[25, 1240], [12, 610], [1, 3]]);
  assert.match(across.target.querySelector(".mark-rect.role-mark").getAttribute("style"), /opacity:0/);
  await across.view.width(700).runAsync();
  assert.match(across.draw(), /= 20 /);
  assert.equal(across.lit()[0][0], 62);
  assert.equal(across.target.querySelectorAll("[data-chart-tiles]").length, 1);

  const counts = [["old", 2025, 11], ["new", 2025, 6], ["old", 2026, 3], ["new", 2026, 8]].map(([way, year, n]) => ({ way, year, n }));
  const upright = { x: { field: "way", type: "nominal" }, y: { field: "n", type: "quantitative" }, color: { field: "year", type: "nominal" } };
  const grouped = await chart({ mark: "bar", encoding: { ...upright, xOffset: { field: "year" } } }, counts);
  assert.match(grouped.draw(), /^Each row of tiles = 1 \(n\)$/);
  assert.ok(grouped.lit().length === 4 && grouped.lit().every(([count, row]) => count === row.n));
  const stacked = await chart({ mark: "bar", encoding: upright }, counts);
  assert.match(stacked.draw(), /= 1 /);
  assert.ok(stacked.lit().length === 4 && stacked.lit().every(([count, row]) => count === row.n));

  const signed = await chart({ mark: "bar", encoding }, [{ site: "a", pages: -40 }, { site: "b", pages: 80 }]);
  assert.ok(signed.draw());
  const [[fall], [rise]] = signed.lit();
  assert.equal(rise, fall * 2);

  for (const spec of [
    { mark: "line", encoding },
    { mark: "bar", encoding: { ...encoding, x: { ...encoding.x, scale: { type: "log" } } } },
    { mark: "bar", encoding: { x: { field: "pages", type: "quantitative", bin: true }, y: { field: "pages", type: "quantitative", bin: true } } },
    { mark: "bar", encoding: { ...encoding, row: { field: "site" } } },
  ]) assert.equal(barMeasure(spec), null);
  const crowded = await chart({ mark: "bar", height: 60, encoding }, Array.from({ length: 40 }, (_, i) => ({ site: `s${i}`, pages: i })));
  assert.equal(crowded.draw(), null);
  assert.equal(crowded.target.querySelector(".mark-rect.role-mark").getAttribute("style"), null);
  for (const finalize of finalizers) finalize();
});
