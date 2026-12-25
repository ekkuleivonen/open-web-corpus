const assert = require("node:assert/strict");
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
  const charts = load("@/features/agent/charts");
  map["@/features/agent/charts"] = charts;
  const visualCard = load("@/features/agent/visual-card");
  return {
    charts,
    visualSpec,
    worldMap: map["@/components/world-map"],
    visualCard,
  };
}

function setupDom(t) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  let resize;
  global.ResizeObserver = class {
    constructor(callback) {
      resize = (width) => callback([{ contentRect: { width } }]);
    }
    observe() {}
    disconnect() {}
  };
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
    delete global.ResizeObserver;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });
  return {
    window,
    client,
    resize: (width) => act(async () => {
      resize(width);
      await new Promise((done) => setTimeout(done, 20));
    }),
    render: (element) => act(async () => root.render(createElement(QueryClientProvider, { client }, element))),
  };
}

test("parseVisualizeOutput parses charts, maps and tables and rejects invalid inputs", () => {
  const { visualSpec } = loadVisualModules();
  const { parseVisualizeOutput } = visualSpec;

  const chartPayload = {
    title: "Pages by site",
    kind: "bars",
    sql: "SELECT site, COUNT(*) AS pages FROM pages GROUP BY site",
    spec: { label_column: "site", value_column: "pages", split_column: null, mark: "bar" },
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
  assert.equal(parsedChart.kind, "bars");
  assert.deepEqual(parsedChart.spec, { label_column: "site", value_column: "pages" });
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
  assert.equal(parseVisualizeOutput({ title: "Bad column", kind: "bars", sql: "SELECT 1", spec: { label_column: 3 } }), null);
  assert.equal(parseVisualizeOutput({ title: "Bad map", kind: "map", sql: "SELECT 1", spec: { country_column: "c" } }), null);
  assert.equal(parseVisualizeOutput({ title: "Bad table spec", kind: "table", sql: "SELECT 1", spec: "bad" }), null);
});

test("rows become objects and only real addresses become links", () => {
  const { rowsToObjects, detectUrlColumn } = loadVisualModules().visualSpec;
  assert.deepEqual(rowsToObjects({ columns: ["site", "pages"], rows: [["example.com", 42], ["news.test"]] }), [
    { site: "example.com", pages: 42 },
    { site: "news.test", pages: null },
  ]);
  assert.equal(detectUrlColumn(["title", "page_url", "count"], [["Hi", "https://example.com/a", 3]]), 1);
  assert.equal(detectUrlColumn(["title", "target"], [["Hi", "https://example.com/b"]], "target"), 1);
  assert.equal(detectUrlColumn(["title", "target"], [["Hi", "javascript:alert(1)"]]), null);
});

function drawer(t) {
  setupDom(t);
  const { drawChart } = loadVisualModules().charts;
  return (kind, spec, rows, options = {}) => {
    const { node, note, legend } = drawChart(kind, { spec, rows, width: 700, expanded: false, ...options });
    const words = [...node.querySelectorAll("text")].map((text) => text.textContent);
    return { node, note, legend, words };
  };
}

test("tileAmount fits the highest amount and always finishes", (t) => {
  setupDom(t);
  const { tileAmount } = loadVisualModules().charts;
  for (const [highest, slots, whole] of [[995, 171, true], [3, 40, true], [0.7, 30, false], [62112, 12, true], [1e12, 9, true]]) {
    const amount = tileAmount(highest, slots, whole);
    assert.ok(highest / amount <= slots + 1e-6, `${highest} in ${slots}`);
    assert.ok(!whole || Number.isInteger(amount));
  }
  for (const [highest, slots] of [[10, 0], [10, -63], [0, 10], [Number.NaN, 10], [10, Number.NaN]]) assert.equal(tileAmount(highest, slots, true), 1);
});

test("Bars state every total, fold small groups together and hold back rows until expanded", (t) => {
  const draw = drawer(t);
  const rows = Array.from({ length: 30 }, (_, index) => ({ site: `s${index}`, pages: 1000 - index }));
  const spec = { label_column: "site", value_column: "pages", unit: "pages" };
  const collapsed = draw("bars", spec, rows);
  assert.ok(collapsed.words.includes("s11") && !collapsed.words.includes("s12"));
  assert.ok(collapsed.words.includes("1,000") && collapsed.words.includes("989"));
  assert.match(collapsed.note, /12 of 30/);
  const all = draw("bars", spec, rows, { expanded: true });
  assert.ok(all.words.includes("s29"));
  assert.doesNotMatch(all.note, /of 30/);

  const split = ["a", "b"].flatMap((site, index) => [50, 40, 30, 5, 4].map((pages, kind) => ({ site, kind: `k${kind}`, pages: pages * (index + 1) })));
  const grouped = draw("bars", { ...spec, split_column: "kind" }, [...split.filter((_, index) => index % 2), ...split.filter((_, index) => index % 2 === 0)]);
  assert.deepEqual(grouped.legend.map(({ name }) => name), ["k0", "k1", "k2", "Other"]);
  assert.equal(new Set(grouped.legend.map(({ colour }) => colour)).size, 4);
  assert.ok(grouped.words.indexOf("b") < grouped.words.indexOf("a"));
  assert.ok(grouped.words.includes("129") && grouped.words.includes("258"));
  assert.throws(() => draw("bars", spec, [{ site: "a", pages: -1 }]), /below zero/);
  assert.throws(() => draw("bars", { label_column: "site" }, rows), /value column/);
});

test("Count over time counts rows or adds counted rows, and keeps empty periods", (t) => {
  const draw = drawer(t);
  const each = ["2026-01-01T10:00:00Z", "2026-01-01T10:10:00Z", "2026-01-01T10:20:00Z", "2026-01-20T10:00:00Z", null].map((time) => ({ time }));
  const counted = draw("count_over_time", { time_column: "time", unit: "captures" }, each);
  assert.ok(counted.words.includes("3"));
  assert.match(counted.note, /each stack = 1 day/);
  const weekly = draw("count_over_time", { time_column: "time", period: "week" }, each);
  assert.match(weekly.note, /each stack = 1 week/);
  const months = Array.from({ length: 24 }, (_, index) => ({ month: new Date(Date.UTC(2025, index, 1)).toISOString(), n: index === 7 ? 1533 : 60 }));
  const monthly = draw("count_over_time", { time_column: "month", count_column: "n" }, months);
  assert.ok(monthly.words.includes("1,533"));
  assert.match(monthly.note, /each stack = 1 month/);
  assert.ok(monthly.words.some((text) => text.startsWith("Jan")));
  assert.throws(() => draw("count_over_time", { time_column: "time" }, [{ time: "soon" }]), /no times/);
});

test("Value over time marks what stayed the same, what changed and where nothing was captured", (t) => {
  const draw = drawer(t);
  const days = (values) => values.flatMap((price, index) => (price === null ? [] : [{ day: new Date(Date.UTC(2026, 0, index + 1)).toISOString(), price, shop: "a" }]));
  const spec = { time_column: "day", value_column: "price", unit: "£" };
  const joins = ({ node }) => [...node.querySelectorAll("g[aria-label='link']")].map((group) => group.querySelectorAll("path, line").length);
  const steady = draw("value_over_time", spec, days([9.5, 9.5, 9.5, 12, 12]));
  assert.deepEqual(joins(steady).sort(), [1, 3]);
  assert.ok(steady.words.includes("£9.50") && steady.words.includes("£12"));
  const gap = draw("value_over_time", spec, days([9.5, 9.5, 9.5, null, null, null, 9.5, 9.5]));
  assert.deepEqual(joins(gap), [3]);
  assert.equal(gap.node.querySelectorAll("g[aria-label='dot'] path").length, 5);

  const evening = draw("value_over_time", spec, [18, 20, 22].map((hour) => ({ day: new Date(2026, 0, 1, hour).toISOString(), price: 1 })));
  assert.ok(evening.words.some((text) => text.startsWith("22:00")));
  const shops = ["a", "b", "c", "d", "e"].flatMap((shop) => days([1, 2]).map((row) => ({ ...row, shop })));
  const panels = draw("value_over_time", { ...spec, split_column: "shop" }, shops);
  assert.ok(["a", "b", "c", "d"].every((shop) => panels.words.includes(shop)) && !panels.words.includes("e"));
  assert.match(panels.note, /4 of 5/);
  assert.equal(draw("value_over_time", { ...spec, split_column: "shop" }, shops, { expanded: true }).note, null);
});

test("Grid adds repeated pairs and Dots keeps both numbers readable", (t) => {
  const draw = drawer(t);
  const spec = { x_column: "tag", y_column: "site", value_column: "n" };
  const grid = draw("grid", spec, [["a", "x", 2], ["a", "x", 3], ["b", "y", 90]].map(([tag, site, n]) => ({ tag, site, n })));
  assert.equal(grid.node.querySelectorAll("g[aria-label='cell'] rect").length, 4);
  assert.ok(grid.words.includes("5") && grid.words.includes("90"));
  assert.throws(() => draw("grid", spec, [{ tag: "a", site: "x", n: -3 }]), /below zero/);
  const heads = draw("grid", spec, ["h1", "h2"].map((tag) => ({ tag, site: "x", n: 1 })));
  assert.ok(heads.words.includes("h1") && heads.words.includes("h2"));
  const days = draw("grid", spec, [["2026-01-01T09:00:00Z", 2], ["2026-01-02T09:00:00Z", 4], ["2026-01-05T09:00:00Z", 1]].map(([tag, n]) => ({ tag, site: "x", n })));
  assert.equal(days.node.querySelectorAll("g[aria-label='cell'] rect").length, 5);
  assert.match(days.note, /each column = 1 day/);
  assert.ok(!days.words.some((text) => text.includes("T09")));

  const shops = ["login", "help"].map((end) => ({ page: `https://account.shop.example/a/long/way/to/${end}`, at: "2026-01-01T00:00:00Z", n: 1 }));
  const names = draw("value_over_time", { time_column: "at", value_column: "n", split_column: "page" }, shops).words;
  assert.equal(new Set(names.filter((name) => name.startsWith("account"))).size, 2);

  const dots = draw("dots", { x_column: "size", y_column: "wait", label_column: "url" }, [
    { size: 10, wait: 5, url: "https://a.test/" }, { size: 90000, wait: 7, url: "https://b.test/" }, { size: null, wait: 7, url: "https://c.test/" },
  ]);
  assert.equal(dots.node.querySelectorAll("g[aria-label='dot'] path").length, 2);
  assert.ok(dots.words.includes("b.test/"));
  const empty = draw("dots", { x_column: "size", y_column: "wait" }, [0, 10, 1000, 90000].map((size) => ({ size, wait: 5 })));
  assert.equal(empty.node.querySelectorAll("g[aria-label='dot'] path").length, 4);
  assert.ok(["0", "10", "1K", "10K"].every((tick) => empty.words.includes(tick)));
  assert.ok(dots.words.some((text) => /^Size .*×10/.test(text)) && dots.words.some((text) => /^Wait/.test(text) && !/×10/.test(text)));
});

test("Every chart survives a narrow card, one row and rows it cannot draw", (t) => {
  const draw = drawer(t);
  const row = { name: "a very long name that needs shortening", n: 1, m: 2, time: "2026-01-01T00:00:00Z" };
  const specs = {
    bars: { label_column: "name", value_column: "n" },
    count_over_time: { time_column: "time" },
    value_over_time: { time_column: "time", value_column: "n" },
    grid: { x_column: "name", y_column: "name", value_column: "n" },
    dots: { x_column: "n", y_column: "m", label_column: "name" },
  };
  for (const [kind, spec] of Object.entries(specs)) {
    for (const width of [240, 1100]) assert.equal(draw(kind, spec, [row], { width }).node.querySelectorAll("[d*='NaN'], [transform*='NaN'], [x*='NaN']").length, 0, kind);
    assert.throws(() => draw(kind, spec, []), Error, kind);
    if (kind !== "count_over_time" && kind !== "grid" && kind !== "bars") assert.throws(() => draw(kind, spec, [{ ...row, n: "words" }]), Error, kind);
  }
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
  const { render, resize } = setupDom(t);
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
  const scope = { generation: 1, networkId: "net-1" };
  const visual = {
    title: "Pages per site",
    kind: "bars",
    sql: "SELECT site, COUNT(*) AS pages FROM pages GROUP BY site",
    spec: { label_column: "site", value_column: "pages" },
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
    }),
  );

  assert.equal(sqlCalls.length, 1);
  assert.deepEqual(sqlCalls[0], { query: visual.sql, scope });
  const drawn = () => document.querySelector("[role='img'][aria-label='Pages per site'] svg");
  assert.equal(drawn(), null);
  await resize(0);
  assert.equal(drawn(), null);
  await resize(600);
  assert.equal(drawn().getAttribute("width"), "600");
  assert.match(drawn().textContent, /example\.com.*news\.test/);
  await resize(420);
  assert.equal(drawn().getAttribute("width"), "420");
  assert.equal(document.querySelectorAll("[role='img'] svg").length, 1);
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

  const tableBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Table");
  assert.ok(tableBtn !== null);
  await act(async () => tableBtn.click());
  assert.equal(drawn(), null);
  assert.match(document.querySelector("table[role='grid']")?.textContent ?? "", /example\.com.*10.*news\.test.*4/);

  const chartBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Chart");
  await act(async () => chartBtn.click());
  await resize(420);
  assert.ok(drawn() !== null);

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

test("VisualCard reports SQL errors and shows rows it cannot draw as a table", async (t) => {
  const { render, resize } = setupDom(t);
  let failSql = true;
  const control = {
    sql: async () => {
      if (failSql) throw new Error("Peer temporarily unreachable");
      return {
        indexingUncertain: false,
        coverage: "1 of 1 expected replies answered.",
        columns: ["x", "y"],
        rows: [["a", -1]],
        elapsedMs: 5,
      };
    },
  };
  const { visualCard } = loadVisualModules({ "@/lib/control": { control } });
  const { VisualCard } = visualCard;

  await render(
    createElement(VisualCard, {
      visual: {
        title: "Falling",
        kind: "bars",
        sql: "SELECT x, y FROM t",
        spec: { label_column: "x", value_column: "y" },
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

  await resize(500);
  assert.match(document.querySelector("table[role='grid']")?.textContent ?? "", /a.*-1/);
  assert.equal(document.querySelector("[role='img']"), null);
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
        kind: "bars",
        sql: "SELECT site, pages FROM stats",
        spec: { label_column: "company", value_column: "pages" },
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
