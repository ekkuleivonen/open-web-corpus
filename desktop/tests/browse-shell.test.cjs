const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

function loadBrowseModules(imports = {}) {
  const map = { ...imports };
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
    "omnibox",
    "results-list",
    "uncaptured-view",
    "page-view",
    "browse-screen",
  ]) {
    const mod = load(`@/features/browse/${name}`);
    map[`./${name}`] = mod;
    map[`@/features/browse/${name}`] = mod;
  }
  return map;
}

async function mountBrowse(t, control) {
  const { window } = new JSDOM("<main></main>");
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

  const scope = { generation: 3, networkId: "atlas" };
  let pathname = "/browse";
  let menuListener = () => {};
  const controlWithSql = {
    sql: async () => ({
      columns: [],
      rows: [],
      coverage: "1/1 indexers answered",
      indexingUncertain: false,
      elapsedMs: 1,
    }),
    ...control,
  };
  const modules = loadBrowseModules({
    "@/lib/control": { control: controlWithSql },
    "@/lib/native": {
      isMac: false,
      shortcut: (key) => `Ctrl+${key}`,
      useMenuEvents: (listener) => {
        menuListener = listener;
      },
    },
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname } }),
    },
  });
  const { BrowseScreen } = modules["@/features/browse/browse-screen"];

  const render = (nextPath = pathname) => {
    pathname = nextPath;
    return act(async () => {
      root.render(createElement(QueryClientProvider, { client }, createElement(BrowseScreen, { scope })));
    });
  };
  await render("/browse");

  const input = () => document.querySelector('input[aria-label="Address or query"]');
  const form = () => document.querySelector('form[role="search"]');
  const button = (label) => {
    const match = [...document.querySelectorAll("button")].find(
      (b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label,
    );
    assert.ok(match, `Missing button ${label} in ${document.body.textContent}`);
    return match;
  };
  const submit = async (value) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input(), value);
      input().dispatchEvent(new window.Event("input", { bubbles: true }));
    });
    await act(async () => {
      form().dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
    });
  };
  const click = (label) => act(async () => button(label).click());
  const text = () => document.body.textContent;

  return {
    scope,
    window,
    input,
    button,
    submit,
    click,
    text,
    render,
    menu: (id) => act(async () => menuListener(id)),
  };
}

test("history stack supports push, back, forward, replace and forward truncation", () => {
  const history = loader({})("@/features/browse/history");
  let state = history.EMPTY_HISTORY;
  assert.equal(history.currentEntry(state), null);
  assert.equal(history.canBack(state), false);
  assert.equal(history.canForward(state), false);

  state = history.pushHistory(state, "pricing");
  assert.deepEqual(history.currentEntry(state), { input: "pricing", tab: "content" });
  assert.equal(history.canBack(state), false);
  assert.equal(history.canForward(state), false);

  state = history.pushHistory(state, "https://acme.example/pricing");
  assert.deepEqual(history.currentEntry(state), { input: "https://acme.example/pricing", tab: "content" });
  assert.equal(history.canBack(state), true);
  assert.equal(history.canForward(state), false);

  state = history.setHistoryTab(state, "rows");
  assert.deepEqual(history.currentEntry(state), { input: "https://acme.example/pricing", tab: "rows" });

  state = history.goBack(state);
  assert.deepEqual(history.currentEntry(state), { input: "pricing", tab: "content" });
  assert.equal(history.canBack(state), false);
  assert.equal(history.canForward(state), true);

  state = history.goForward(state);
  assert.deepEqual(history.currentEntry(state), { input: "https://acme.example/pricing", tab: "rows" });
  assert.equal(history.canBack(state), true);
  assert.equal(history.canForward(state), false);

  state = history.goBack(state);
  state = history.pushHistory(state, "https://other.example/docs");
  assert.deepEqual(state.entries, [
    { input: "pricing", tab: "content" },
    { input: "https://other.example/docs", tab: "content" },
  ]);
  assert.equal(state.index, 1);
  assert.equal(history.canForward(state), false);

  state = history.replaceHistory(state, "https://other.example/docs/");
  assert.deepEqual(history.currentEntry(state), { input: "https://other.example/docs/", tab: "content" });
  assert.equal(state.entries.length, 2);
});

test("URL candidate detection and coverage formatting match navigation rules", () => {
  const { detectUrlCandidate, formatCoverage, isMissingHolderError } = loader({})("@/features/browse/history");

  assert.equal(detectUrlCandidate("acme.example/terms"), "https://acme.example/terms");
  assert.equal(detectUrlCandidate("https://Acme.Example/path#frag"), "https://acme.example/path");
  assert.equal(detectUrlCandidate("http://127.0.0.1:8080/status"), "http://127.0.0.1:8080/status");
  assert.equal(detectUrlCandidate("localhost:3000/home"), "https://localhost:3000/home");
  assert.equal(detectUrlCandidate("pricing"), null);
  assert.equal(detectUrlCandidate("pricing terms"), null);
  assert.equal(detectUrlCandidate("site:acme.example"), null);
  assert.equal(detectUrlCandidate("report.json"), null);
  assert.equal(detectUrlCandidate("ftp://acme.example/file"), null);

  assert.equal(isMissingHolderError("0 of 1 peers answered; no holder could be read for acme.example"), true);
  assert.equal(isMissingHolderError("peer stopped"), false);

  const partial = formatCoverage({
    mode: "search",
    targetUrl: null,
    results: [],
    coverage: "2/3 indexers answered",
    indexingUncertain: true,
    answered: 2,
    expected: 3,
    missing: ["news.example"],
    capturesReady: 97,
    capturesArchived: 100,
    elapsedMs: 12,
  });
  assert.equal(partial.uncertain, true);
  assert.match(partial.text, /2\/3 indexers answered.*97 of 100 archived captures.*3 captures awaiting indexing.*Missing sites: news\.example/);
});

test("omnibox search renders SERP coverage, opens Page View, switches tabs and navigates Back and Forward", async (t) => {
  const queries = [];
  const crawls = [];
  const hitA = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 4,
    snippet: "Transparent monthly plans for teams.",
  };
  const hitB = {
    url: "https://beta.example/plans",
    site: "beta.example",
    title: "Beta Plans",
    format: "json",
    observedAt: "2026-12-19T08:00:00Z",
    captures: 1,
    snippet: "API pricing overview.",
  };
  const control = {
    query: async (input, _signal, scope) => {
      queries.push({ input, scope });
      if (input === "pricing") {
        return {
          mode: "search",
          targetUrl: null,
          results: [hitA, hitB],
          coverage: "3/3 indexers answered",
          indexingUncertain: false,
          answered: 3,
          expected: 3,
          missing: [],
          capturesReady: 50,
          capturesArchived: 50,
          elapsedMs: 14,
        };
      }
      return {
        mode: "navigation",
        targetUrl: hitA.url,
        results: [hitA],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 4,
        capturesArchived: 4,
        elapsedMs: 8,
      };
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
    },
  };

  const ui = await mountBrowse(t, control);
  assert.match(ui.text(), /Browse the corpus/);
  assert.equal(ui.button("Back").disabled, true);
  assert.equal(ui.button("Forward").disabled, true);

  await ui.submit("pricing");
  assert.match(ui.text(), /2 pages across 2 sites · 3\/3 indexers answered/);
  assert.match(ui.text(), /Acme Pricing.*https:\/\/acme\.example\/pricing.*4 captures.*Transparent monthly plans/);
  assert.match(ui.text(), /Beta Plans.*https:\/\/beta\.example\/plans.*1 capture/);

  const firstResult = [...document.querySelectorAll("ul button")].find((b) => b.textContent.includes("Acme Pricing"));
  await act(async () => firstResult.click());
  assert.equal(ui.input().value, "https://acme.example/pricing");
  assert.match(ui.text(), /Timeline.*Fetch now.*Acme Pricing/);
  assert.equal(ui.button("Content").getAttribute("aria-selected"), "true");
  assert.equal(ui.button("Links").getAttribute("aria-selected"), "false");
  assert.equal(ui.button("Rows").getAttribute("aria-selected"), "false");

  await ui.click("Links");
  assert.equal(ui.button("Links").getAttribute("aria-selected"), "true");
  await ui.click("Rows");
  assert.equal(ui.button("Rows").getAttribute("aria-selected"), "true");

  await ui.click("Fetch now");
  assert.deepEqual(crawls, [
    {
      scope: ui.scope,
      request: {
        pattern: "https://acme.example/pricing",
        from: "https://acme.example/pricing",
        limit: 1,
      },
    },
  ]);

  await ui.render("/sql");
  assert.ok(ui.input().closest("[hidden]"));
  await ui.render("/browse");
  assert.equal(ui.input().closest("[hidden]"), null);
  assert.equal(ui.input().value, "https://acme.example/pricing");

  assert.equal(ui.button("Back").disabled, false);
  await ui.click("Back");
  assert.equal(ui.input().value, "pricing");
  assert.match(ui.text(), /2 pages across 2 sites/);
  assert.equal(ui.button("Forward").disabled, false);

  await ui.click("Forward");
  assert.equal(ui.input().value, "https://acme.example/pricing");
  assert.match(ui.text(), /Acme Pricing/);
  assert.equal(ui.button("Rows").getAttribute("aria-selected"), "true");
  assert.equal(ui.button("Content").getAttribute("aria-selected"), "false");
  assert.deepEqual(
    queries.map((q) => q.input),
    ["pricing", "https://acme.example/pricing", "pricing", "https://acme.example/pricing"],
  );
});

test("uncaptured URL view triggers 1-page ranked crawl on Fetch this page", async (t) => {
  const crawls = [];
  const control = {
    query: async () => ({
      mode: "navigation",
      targetUrl: "https://acme.example/terms",
      results: [],
      coverage: "1/1 indexers answered",
      indexingUncertain: false,
      answered: 1,
      expected: 1,
      missing: [],
      capturesReady: 0,
      capturesArchived: 0,
      elapsedMs: 5,
    }),
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
    },
  };

  const ui = await mountBrowse(t, control);
  await ui.submit("acme.example/terms");
  assert.match(ui.text(), /https:\/\/acme\.example\/terms/);
  assert.match(ui.text(), /No captures found for this URL/);
  assert.match(ui.text(), /Index coverage: 1\/1 indexers answered/);
  assert.equal(document.querySelector('aside[aria-label="Capture timeline"]'), null);

  await ui.click("Fetch this page");
  assert.deepEqual(crawls, [
    {
      scope: ui.scope,
      request: {
        pattern: "https://acme.example/terms",
        from: "https://acme.example/terms",
        limit: 1,
      },
    },
  ]);
  assert.match(ui.text(), /Fetch requested for this page/);
});

test("failed query discards prior results and missing holder on URL offers Fetch now honestly while text query shows error", async (t) => {
  const crawls = [];
  let mode = "serp";
  const control = {
    query: async (input) => {
      if (mode === "serp") {
        return {
          mode: "search",
          targetUrl: null,
          results: [
            {
              url: "https://old.example/page",
              site: "old.example",
              title: "Old Result",
              format: "html",
              observedAt: "2026-12-20T10:00:00Z",
              captures: 2,
              snippet: "Should vanish on error.",
            },
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          answered: 1,
          expected: 1,
          missing: [],
          capturesReady: 2,
          capturesArchived: 2,
          elapsedMs: 5,
        };
      }
      if (mode === "missing-holder") {
        throw new Error(`0 of 1 peers answered; no holder could be read for ${input}`);
      }
      throw new Error("peer connection lost");
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
    },
  };

  const ui = await mountBrowse(t, control);
  await ui.submit("old query");
  assert.match(ui.text(), /Old Result/);

  mode = "error";
  await ui.submit("next query");
  assert.doesNotMatch(ui.text(), /Old Result/);
  assert.match(ui.text(), /Could not complete lookup.*peer connection lost/);
  assert.equal([...document.querySelectorAll("button")].some((b) => b.textContent.includes("Fetch")), false);

  mode = "missing-holder";
  await ui.submit("text search");
  assert.match(ui.text(), /Could not complete lookup.*no holder could be read/);
  assert.equal([...document.querySelectorAll("button")].some((b) => b.textContent.includes("Fetch")), false);

  await ui.submit("acme.example/terms");
  assert.match(ui.text(), /https:\/\/acme\.example\/terms/);
  assert.match(ui.text(), /Could not check whether this URL is captured/);
  assert.doesNotMatch(ui.text(), /No captures found for this URL/);
  assert.match(ui.text(), /no holder could be read for acme\.example\/terms/);
  assert.ok(ui.button("Try again"));

  await ui.click("Fetch this page");
  assert.deepEqual(crawls, [
    {
      scope: ui.scope,
      request: {
        pattern: "https://acme.example/terms",
        from: "https://acme.example/terms",
        limit: 1,
      },
    },
  ]);
});

test("sidebar order, shortcuts, default redirect and native Go menu match Browse-first layout", () => {
  const { destinations } = loader({})("@/app/navigation");
  assert.deepEqual(
    destinations.map(({ command, to, label, key }) => ({ command, to, label, key })),
    [
      { command: "go-browse", to: "/browse", label: "Browse", key: "1" },
      { command: "go-sql", to: "/sql", label: "SQL", key: "2" },
      { command: "go-crawls", to: "/crawls", label: "Crawls", key: "3" },
      { command: "go-peer", to: "/peer", label: "My fleet", key: "4" },
      { command: "go-logs", to: "/logs", label: "Logs", key: "5" },
      { command: "go-network", to: "/network", label: "Network", key: "6" },
    ],
  );

  const routes = loader({
    "@tanstack/react-router": {
      createRootRoute: () => ({ addChildren: (items) => items }),
      createRoute: (route) => route,
      createRouter: ({ routeTree }) => routeTree,
      createHashHistory: () => null,
      redirect: ({ to }) => new Error(to),
    },
    "@/features/network/network-screen": {},
    "@/features/crawls/crawls-screen": {},
    "@/features/logs/logs-screen": {},
    "@/features/peer/peer-screen": {},
    "@/features/query/query-screen": {},
    "./shell": {},
  })("@/app/router").router;
  assert.throws(routes.find((r) => r.path === "/").beforeLoad, /\/browse/);

  const libRs = readFileSync(path.join(__dirname, "../src-tauri/src/lib.rs"), "utf8");
  for (const item of destinations) {
    assert.ok(
      libRs.includes(`("${item.command}", "${item.label}", "CmdOrCtrl+${item.key}")`),
      `Missing GO_ITEMS entry for ${item.command}`,
    );
  }
});
