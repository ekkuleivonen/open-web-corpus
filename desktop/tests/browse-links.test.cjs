const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

function loadLinksModules(imports = {}) {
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
    responseTime: 120,
    byteLength: 2048,
    hasBody: true,
    contentSha256: "sha-1",
    requestedUrl: "https://acme.example/legal/ssa",
    peer: "peer-1",
    fleetId: "fleet-1",
    change: "changed",
    ...overrides,
  };
}

function makeHit(overrides = {}) {
  return {
    url: "https://acme.example/legal/ssa",
    site: "acme.example",
    title: "Acme Legal SSA",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 2,
    snippet: "Service agreement.",
    ...overrides,
  };
}

async function mountLinksView(t, { hit = makeHit(), capture = makeCapture(), sqlHandler, refreshTick = 0 }) {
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

  const scope = { generation: 5, networkId: "atlas" };
  const sqlCalls = [];
  const openedUrls = [];

  const control = {
    sql: async (sql, signal, callScope) => {
      sqlCalls.push({ sql, scope: callScope });
      return sqlHandler(sql, signal, callScope);
    },
  };

  const modules = loadLinksModules({ "@/lib/control": { control } });
  const { LinksView } = modules["@/features/browse/links-view"];

  const render = (next = {}) =>
    act(async () => {
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(LinksView, {
            scope: next.scope ?? scope,
            hit: next.hit ?? hit,
            capture: next.capture ?? capture,
            onOpenUrl: (url) => openedUrls.push(url),
            refreshTick: next.refreshTick ?? refreshTick,
          }),
        ),
      );
    });

  await render();

  return {
    scope,
    sqlCalls,
    openedUrls,
    render,
    text: () => document.body.textContent,
    orb: (id) => document.querySelector(`button[value="${id}"]`),
    orbs: () => [...document.querySelectorAll("button.linked")],
    edges: () => [...document.querySelectorAll("svg g[data-direction]")],
  };
}

test("outgoingLinksSql, incomingLinksSql, capturedSitesSql and groupLinks build valid queries and group cleanly", () => {
  const sql = loader({})("@/features/browse/sql");

  const outQuery = sql.outgoingLinksSql("acme.example", "cap-'1", 500);
  assert.match(outQuery, /SELECT site_of\(l\.target_host\) AS target_site, l\.target_url, l\.anchor_text/);
  assert.match(outQuery, /FROM captures c\s+JOIN links l USING \(capture_id\)/);
  assert.match(outQuery, /WHERE c\.site = 'acme\.example' AND c\.capture_id = 'cap-''1'/);
  assert.match(outQuery, /ORDER BY target_site, l\.target_url, l\.node_index/);
  assert.match(outQuery, /LIMIT 501/);

  const inQuery = sql.incomingLinksSql("https://acme.example/it's", 500);
  assert.match(inQuery, /SELECT p\.site, p\.url, l\.anchor_text/);
  assert.match(inQuery, /FROM pages p\s+JOIN links l USING \(capture_id\)/);
  assert.match(inQuery, /WHERE l\.target_url = 'https:\/\/acme\.example\/it''s'/);
  assert.match(inQuery, /ORDER BY p\.site, p\.url, l\.node_index/);
  assert.match(inQuery, /LIMIT 501/);

  const sitesQuery = sql.capturedSitesSql();
  assert.match(sitesQuery, /SELECT DISTINCT site\s+FROM hosts\s+WHERE pages > 0/);
  assert.doesNotMatch(sitesQuery, /WHERE site IN/i);

  const capturedSet = sql.parseCapturedSites([["ec.europa.eu"], ["acme.example"], [""], [null]]);
  assert.deepEqual([...capturedSet], ["ec.europa.eu", "acme.example"]);

  const outgoingRows = [
    ["ec.europa.eu", "https://ec.europa.eu/privacy", "Privacy notice"],
    ["ec.europa.eu", "https://ec.europa.eu/privacy", "Privacy notice"],
    ["ec.europa.eu", "https://ec.europa.eu/privacy", "EU rules"],
    ["ico.org.uk", "https://ico.org.uk/guidance", "   "],
    ["acme.example", "https://acme.example/about", null],
  ];
  const outgoing = sql.groupLinks(outgoingRows, "outgoing", capturedSet);
  assert.equal(outgoing.totalLinks, 5);
  assert.equal(outgoing.overflowCount, 0);
  assert.deepEqual(
    outgoing.groups.map((g) => [g.id, g.site, g.direction, g.captured, g.count]),
    [
      ["out:ec.europa.eu", "ec.europa.eu", "outgoing", true, 3],
      ["out:acme.example", "acme.example", "outgoing", true, 1],
      ["out:ico.org.uk", "ico.org.uk", "outgoing", false, 1],
    ],
  );
  assert.deepEqual(outgoing.groups[0].links, [
    { url: "https://ec.europa.eu/privacy", anchorText: "EU rules", count: 1 },
    { url: "https://ec.europa.eu/privacy", anchorText: "Privacy notice", count: 2 },
  ]);
  assert.deepEqual(outgoing.groups[2].links, [
    { url: "https://ico.org.uk/guidance", anchorText: null, count: 1 },
  ]);

  const unknownOutgoing = sql.groupLinks(outgoingRows, "outgoing", null);
  assert.equal(unknownOutgoing.groups.every((g) => g.captured === null), true);

  const incoming = sql.groupLinks(
    [
      ["acme.example", "https://acme.example/", "Legal"],
      ["watchdog.org", "https://watchdog.org/report", "Terms"],
    ],
    "incoming",
    null,
  );
  assert.deepEqual(
    incoming.groups.map((g) => [g.id, g.captured, g.count]),
    [
      ["in:acme.example", true, 1],
      ["in:watchdog.org", true, 1],
    ],
  );

  const manyRows = Array.from({ length: 15 }, (_, i) => [
    `site${String(i).padStart(2, "0")}.test`,
    `https://site${i}.test/page`,
    `Link ${i}`,
  ]);
  const capped = sql.groupLinks(manyRows, "outgoing", capturedSet, 12);
  assert.equal(capped.groups.length, 15);
  assert.equal(capped.displayed.length, 12);
  assert.equal(capped.overflowCount, 3);
});

const sidecar = { skip: !process.env.OWC_TEST_PEER };

test("links SQL queries execute cleanly against real OWC SQL", sidecar, (t) => {
  const owc = require("./peer.cjs")(t);
  const ask = (query) =>
    owc("sql", query)
      .trim()
      .split("\n")
      .slice(1, -1)
      .map((line) => line.trim().split(/\s{2,}/));
  const sql = loader({})("@/features/browse/sql");

  const outQuery = `WITH captures(capture_id, site) AS (VALUES ('c1', 'acme.test')),
    links(capture_id, node_index, target_host, target_url, anchor_text) AS (VALUES
      ('c1', 2, 'www.beta.test', 'https://www.beta.test/docs', 'Docs'),
      ('c1', 1, 'alpha.test', 'https://alpha.test/', 'Home'))
    ${sql.outgoingLinksSql("acme.test", "c1", 500)}`;
  assert.deepEqual(ask(outQuery), [
    ["alpha.test", "https://alpha.test/", "Home"],
    ["beta.test", "https://www.beta.test/docs", "Docs"],
  ]);

  const inQuery = `WITH pages(site, url, capture_id) AS (VALUES
      ('news.test', 'https://news.test/story', 'c9'),
      ('blog.test', 'https://blog.test/post', 'c8')),
    links(capture_id, node_index, target_url, anchor_text) AS (VALUES
      ('c9', 4, 'https://acme.test/ssa', 'Agreement'),
      ('c8', 1, 'https://acme.test/ssa', 'Source'),
      ('c8', 2, 'https://other.test/', 'Other'))
    ${sql.incomingLinksSql("https://acme.test/ssa", 500)}`;
  assert.deepEqual(ask(inQuery), [
    ["blog.test", "https://blog.test/post", "Source"],
    ["news.test", "https://news.test/story", "Agreement"],
  ]);

  const capturedQuery = `WITH hosts(host, site, pages) AS (VALUES
      ('www.alpha.test', 'alpha.test', 3),
      ('docs.alpha.test', 'alpha.test', 2),
      ('empty.test', 'empty.test', 0))
    SELECT site FROM (${sql.capturedSitesSql()}) ORDER BY site`;
  assert.deepEqual(ask(capturedQuery), [["alpha.test"]]);

  const emptyTables = (query) => {
    const tables = ["captures", "pages", "links", "hosts"];
    const inputs = tables.map((table) => `${table} AS (SELECT * FROM ${table} LIMIT 0)`);
    return `WITH ${inputs.join(", ")} ${query}`;
  };
  assert.deepEqual(ask(emptyTables(sql.outgoingLinksSql("acme.test", "c1"))), []);
  assert.deepEqual(ask(emptyTables(sql.incomingLinksSql("https://acme.test/ssa"))), []);
  assert.deepEqual(ask(emptyTables(sql.capturedSitesSql())), []);
});

test("linksLayout keeps incoming nodes left, outgoing nodes right and handles empty or dense sides", () => {
  const { linksLayout } = loader({})("@/features/browse/links-layout");

  const cases = [
    [],
    [{ direction: "incoming", count: 4 }],
    [{ direction: "outgoing", count: 7 }],
    [
      { direction: "incoming", count: 5 },
      { direction: "incoming", count: 2 },
      { direction: "incoming", count: 1 },
    ],
    [
      { direction: "outgoing", count: 10 },
      { direction: "outgoing", count: 3 },
      { direction: "outgoing", count: 1 },
    ],
    [
      { direction: "incoming", count: 8 },
      { direction: "incoming", count: 3 },
      { direction: "incoming", count: 1 },
      { direction: "outgoing", count: 12 },
      { direction: "outgoing", count: 6 },
      { direction: "outgoing", count: 2 },
      { direction: "outgoing", count: 1 },
    ],
    [
      ...Array.from({ length: 12 }, (_, i) => ({ direction: "incoming", count: 24 - i })),
      ...Array.from({ length: 12 }, (_, i) => ({ direction: "outgoing", count: 30 - i })),
    ],
  ];

  for (const [width, height] of [
    [360, 440],
    [560, 460],
    [900, 500],
    [1200, 700],
  ]) {
    for (const items of cases) {
      const layout = linksLayout(items, width, height, false);
      const settled = layout.tick(0, true);
      assert.equal(settled.length, items.length + 1);
      const centre = settled[0];
      assert.ok(Number.isFinite(centre.x) && Number.isFinite(centre.y));
      assert.ok(centre.x > 0 && centre.x < width);
      assert.ok(centre.y > 0 && centre.y < height);

      for (let i = 0; i < items.length; i += 1) {
        const pt = settled[i + 1];
        assert.ok(Number.isFinite(pt.x) && Number.isFinite(pt.y));
        assert.ok(Number.isFinite(pt.ux) && Number.isFinite(pt.uy));
        assert.ok(pt.x >= 0 && pt.x <= width);
        assert.ok(pt.y >= 0 && pt.y <= height);
        assert.ok(pt.labelWidth >= 32);
        if (items[i].direction === "incoming") {
          assert.ok(pt.x < centre.x, `Expected incoming node ${i} (${pt.x}) left of centre (${centre.x})`);
        } else {
          assert.ok(pt.x > centre.x, `Expected outgoing node ${i} (${pt.x}) right of centre (${centre.x})`);
        }
      }

      if (items.length > 0) {
        layout.pin(1, 20, -15);
        const moved = layout.tick(1000, false);
        assert.ok(Number.isFinite(moved[1].x) && Number.isFinite(moved[1].y));
      }
    }
  }
});

test("LinksView renders incoming and outgoing orbs, marks uncaptured sites dashed and opens clicked URLs", async (t) => {
  const ui = await mountLinksView(t, {
    sqlHandler: async (sql) => {
      if (sql.includes("FROM captures c")) {
        return {
          columns: ["target_site", "target_url", "anchor_text"],
          rows: [
            ["ec.europa.eu", "https://ec.europa.eu/privacy", "EU Privacy"],
            ["ec.europa.eu", "https://ec.europa.eu/privacy", "EU Privacy"],
            ["ico.org.uk", "https://ico.org.uk/guidance", "ICO guidance"],
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 3,
        };
      }
      if (sql.includes("FROM pages p")) {
        return {
          columns: ["site", "url", "anchor_text"],
          rows: [
            ["watchdog.org", "https://watchdog.org/review", "Read agreement"],
            ["watchdog.org", "https://watchdog.org/summary", ""],
          ],
          coverage: "2/2 indexers answered",
          indexingUncertain: false,
          elapsedMs: 5,
        };
      }
      if (sql.includes("FROM hosts")) {
        return {
          columns: ["site"],
          rows: [["ec.europa.eu"], ["watchdog.org"], ["acme.example"]],
          coverage: "2/2 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /2 incoming links across 1 site/);
  assert.match(ui.text(), /3 outgoing links across 2 sites/);
  assert.match(ui.text(), /Select a site to inspect its links\./);
  assert.doesNotMatch(ui.text(), /indexers answered|peers answered/);

  const inOrb = ui.orb("in:watchdog.org");
  const capturedOrb = ui.orb("out:ec.europa.eu");
  const uncapturedOrb = ui.orb("out:ico.org.uk");
  assert.ok(inOrb);
  assert.ok(capturedOrb);
  assert.ok(uncapturedOrb);

  assert.equal(inOrb.getAttribute("data-direction"), "incoming");
  assert.equal(inOrb.getAttribute("data-captured"), "true");
  assert.equal(capturedOrb.getAttribute("data-captured"), "true");
  assert.equal(uncapturedOrb.getAttribute("data-captured"), "false");

  const uncapturedEdge = ui.edges().find((g) => g.getAttribute("data-captured") === "false");
  assert.ok(uncapturedEdge);
  assert.equal(uncapturedEdge.querySelector("line").getAttribute("stroke-dasharray"), "4 3");

  const capturedEdge = ui.edges().find((g) => g.getAttribute("data-direction") === "outgoing" && g.getAttribute("data-captured") === "true");
  assert.ok(capturedEdge);
  assert.equal(capturedEdge.querySelector("line").getAttribute("stroke-dasharray"), null);

  await act(async () => inOrb.click());
  assert.equal(inOrb.getAttribute("aria-pressed"), "true");
  assert.match(ui.text(), /watchdog\.org·2 incoming links/);
  assert.match(ui.text(), /https:\/\/watchdog\.org\/review/);
  assert.match(ui.text(), /“Read agreement”/);

  const incomingUrlButton = [...document.querySelectorAll("section ul button")].find((b) =>
    b.textContent.includes("https://watchdog.org/review"),
  );
  assert.ok(incomingUrlButton);
  await act(async () => incomingUrlButton.click());
  assert.deepEqual(ui.openedUrls, ["https://watchdog.org/review"]);

  await act(async () => uncapturedOrb.click());
  assert.equal(uncapturedOrb.getAttribute("aria-pressed"), "true");
  assert.match(ui.text(), /ico\.org\.uk·1 outgoing link.*uncaptured/);
  assert.match(ui.text(), /https:\/\/ico\.org\.uk\/guidance/);
  assert.match(ui.text(), /“ICO guidance”/);

  const outgoingUrlButton = [...document.querySelectorAll("section ul button")].find((b) =>
    b.textContent.includes("https://ico.org.uk/guidance"),
  );
  await act(async () => outgoingUrlButton.click());
  assert.deepEqual(ui.openedUrls, ["https://watchdog.org/review", "https://ico.org.uk/guidance"]);

  await act(async () => capturedOrb.click());
  assert.match(ui.text(), /ec\.europa\.eu·2 outgoing links.*captured/);
  assert.match(ui.text(), /×2/);

  await ui.render({
    hit: makeHit({ url: "https://acme.example/other" }),
    capture: makeCapture({ id: "cap-2" }),
  });
  assert.ok(document.querySelector('section[aria-label^="Links for "]') === null);
});

test("LinksView works for JSON and CSV pages with incoming backlinks only", async (t) => {
  const ui = await mountLinksView(t, {
    hit: makeHit({ url: "https://data.example/prices.csv", site: "data.example", format: "csv" }),
    capture: makeCapture({ id: "cap-csv", format: "csv", mediaType: "text/csv", hasBody: true }),
    sqlHandler: async (sql) => {
      if (sql.includes("FROM captures c")) {
        return {
          columns: ["target_site", "target_url", "anchor_text"],
          rows: [],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("FROM pages p")) {
        return {
          columns: ["site", "url", "anchor_text"],
          rows: [["portal.example", "https://portal.example/datasets", "Download CSV"]],
          coverage: "2/2 indexers answered",
          indexingUncertain: false,
          elapsedMs: 4,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.equal(ui.sqlCalls.some((c) => c.sql.includes("FROM hosts")), false);
  assert.match(ui.text(), /1 incoming link across 1 site/);
  assert.match(ui.text(), /0 outgoing links across 0 sites/);
  const orb = ui.orb("in:portal.example");
  assert.ok(orb);
  await act(async () => orb.click());
  assert.match(ui.text(), /https:\/\/portal\.example\/datasets/);
  assert.match(ui.text(), /“Download CSV”/);
});

test("LinksView surfaces incoming errors, uncertain coverage and caps honestly without hiding successful direction", async (t) => {
  let failIncoming = true;
  const ui = await mountLinksView(t, {
    sqlHandler: async (sql) => {
      if (sql.includes("FROM pages p")) {
        if (failIncoming) throw new Error("cross-site peer timed out");
        return {
          columns: ["site", "url", "anchor_text"],
          rows: [["news.example", "https://news.example/article", "Citation"]],
          coverage: "2/2 indexers answered",
          indexingUncertain: false,
          elapsedMs: 4,
        };
      }
      if (sql.includes("FROM captures c")) {
        const rows = Array.from({ length: 501 }, (_, i) => [
          `site${String(i % 14).padStart(2, "0")}.example`,
          `https://site${i % 14}.example/p/${i}`,
          `Link ${i}`,
        ]);
        return {
          columns: ["target_site", "target_url", "anchor_text"],
          rows,
          coverage: "Coverage: 95 of 100 archived captures. 5 awaiting indexing.",
          indexingUncertain: true,
          elapsedMs: 6,
        };
      }
      if (sql.includes("FROM hosts")) {
        throw new Error("hosts table unreachable");
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /Could not load incoming links.*cross-site peer timed out/);
  assert.match(ui.text(), /Could not check which outgoing sites are captured: hosts table unreachable/);
  assert.match(ui.text(), /95 of 100 archived captures · 5 captures awaiting indexing/);
  assert.match(ui.text(), /Outgoing links capped at 500/);
  assert.match(ui.text(), /Showing top 12 outgoing sites \(2 more not shown\)/);
  assert.equal(ui.orbs().length, 12);
  assert.equal(ui.orbs().every((b) => b.getAttribute("data-captured") === "unknown"), true);

  failIncoming = false;
  const retryButtons = [...document.querySelectorAll('[role="alert"] button')];
  assert.ok(retryButtons.length >= 1);
  await act(async () => retryButtons[0].click());
  assert.ok(ui.orb("in:news.example"));
  assert.doesNotMatch(ui.text(), /Could not load incoming links/);
});

test("LinksView distinguishes uncertain empty results from confirmed empty results", async (t) => {
  const ui = await mountLinksView(t, {
    sqlHandler: async () => ({
      columns: [],
      rows: [],
      coverage: "1/3 indexers answered · 4 awaiting indexing",
      indexingUncertain: true,
      elapsedMs: 3,
    }),
  });

  assert.match(ui.text(), /1\/3 indexers answered · 4 captures awaiting indexing/);
  assert.match(ui.text(), /No links indexed yet\. Check indexing before ruling out links for this page\./);
  assert.doesNotMatch(ui.text(), /No incoming or outgoing links indexed for this page\./);
});

test("LinksView deduplicates and normalises partial SQL coverage without concatenating peers", async (t) => {
  const ui = await mountLinksView(t, {
    sqlHandler: async (sql) => {
      if (sql.includes("FROM pages p")) {
        return {
          columns: ["site", "url", "anchor_text"],
          rows: [["watchdog.org", "https://watchdog.org/review", "Review"]],
          coverage: "4 of 6 peers answered. Missing sites: news.test. Coverage: 1,089 of 1,100 archived captures. 11 awaiting indexing.",
          indexingUncertain: true,
          elapsedMs: 5,
        };
      }
      if (sql.includes("FROM captures c")) {
        return {
          columns: ["target_site", "target_url", "anchor_text"],
          rows: [["ec.europa.eu", "https://ec.europa.eu/privacy", "Privacy"]],
          coverage: "1 of 1 peers answered. Coverage: 12 of 12 archived captures.",
          indexingUncertain: false,
          elapsedMs: 3,
        };
      }
      if (sql.includes("FROM hosts")) {
        return {
          columns: ["site"],
          rows: [["ec.europa.eu"]],
          coverage: "6 of 6 peers answered. Coverage: 1,100 of 1,100 archived captures.",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(
    ui.text(),
    /4\/6 indexers answered · 1,089 of 1,100 archived captures · 11 captures awaiting indexing · Missing sites: news\.test/,
  );
  assert.doesNotMatch(ui.text(), /peers answered|1\/1 indexers answered|6\/6 indexers answered/);
});

test("PageView wires the Links tab to LinksView and navigates when a link URL is clicked", async (t) => {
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

  const scope = { generation: 6, networkId: "atlas" };
  const openedUrls = [];
  const control = {
    sql: async (sql) => {
      if (sql.includes("FROM captures\nWHERE site =")) {
        return {
          columns: [],
          rows: [
            [
              "cap-1",
              "2026-12-20T10:00:00Z",
              200,
              false,
              "[]",
              null,
              "text/html",
              "html",
              95,
              1024,
              true,
              "sha-1",
              "https://acme.example/legal/ssa",
              "peer-1",
              "fleet-1",
              null,
            ],
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("FROM captures c\nJOIN links l")) {
        return {
          columns: ["target_site", "target_url", "anchor_text"],
          rows: [["ico.org.uk", "https://ico.org.uk/privacy", "UK ICO"]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("FROM pages p\nJOIN links l")) {
        return {
          columns: ["site", "url", "anchor_text"],
          rows: [],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("FROM hosts")) {
        return {
          columns: ["site"],
          rows: [["acme.example"]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      return {
        columns: [],
        rows: [],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        elapsedMs: 1,
      };
    },
    requestCrawl: async () => {},
  };

  const modules = loadLinksModules({ "@/lib/control": { control } });
  const { PageView } = modules["@/features/browse/page-view"];

  await act(async () => {
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(PageView, {
          scope,
          hit: makeHit(),
          tab: "links",
          onTabChange: () => {},
          onOpenUrl: (url) => openedUrls.push(url),
          onRefresh: () => {},
        }),
      ),
    );
  });

  const orb = document.querySelector('button[value="out:ico.org.uk"]');
  assert.ok(orb);
  assert.equal(orb.getAttribute("data-captured"), "false");
  await act(async () => orb.click());

  const urlButton = [...document.querySelectorAll("section ul button")].find((b) =>
    b.textContent.includes("https://ico.org.uk/privacy"),
  );
  assert.ok(urlButton);
  await act(async () => urlButton.click());
  assert.deepEqual(openedUrls, ["https://ico.org.uk/privacy"]);
});
