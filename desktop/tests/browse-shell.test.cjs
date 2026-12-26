const assert = require("node:assert/strict");
const { existsSync, readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createContext, createElement, cloneElement, useContext, useState } = require("react");
const loader = require("./loader.cjs");

function createDropdownMenuStub() {
  const MenuContext = createContext({ open: false, setOpen: () => {} });
  return {
    DropdownMenu: ({ open, onOpenChange, children }) => {
      const [internalOpen, setInternalOpen] = useState(false);
      const isOpen = open !== undefined ? open : internalOpen;
      const setOpen = (next) => {
        if (open === undefined) setInternalOpen(next);
        onOpenChange?.(next);
      };
      return createElement(MenuContext.Provider, { value: { open: isOpen, setOpen } }, createElement("div", { "data-slot": "dropdown-menu" }, children));
    },
    DropdownMenuTrigger: ({ asChild, children }) => {
      const { open, setOpen } = useContext(MenuContext);
      if (asChild && children && typeof children === "object") {
        const existingClick = children.props?.onClick;
        return cloneElement(children, {
          onClick: (event) => {
            existingClick?.(event);
            if (!event.defaultPrevented) setOpen(!open);
          },
        });
      }
      return createElement("button", { type: "button", onClick: () => setOpen(!open) }, children);
    },
    DropdownMenuContent: ({ children }) => {
      const { open } = useContext(MenuContext);
      if (!open) return null;
      return createElement("div", { role: "menu" }, children);
    },
    DropdownMenuItem: ({ children, onSelect }) => {
      const { setOpen } = useContext(MenuContext);
      return createElement(
        "button",
        {
          type: "button",
          role: "menuitem",
          onClick: () => {
            onSelect?.();
            setOpen(false);
          },
        },
        children,
      );
    },
    DropdownMenuSeparator: () => createElement("hr"),
    DropdownMenuShortcut: ({ children }) => createElement("span", null, children),
  };
}

function loadBrowseModules(imports = {}) {
  const map = { ...imports };
  const load = loader(map);
  const resizable = load("@/components/layout/resizable");
  map["./column-widths"] = load("@/components/column-widths");
  map["./resizable"] = resizable;
  map["./layout/resizable"] = resizable;
  map["@/components/layout/resizable"] = resizable;
  map["@/components/data-table"] = load("@/components/data-table");
  const navigation = load("@/app/navigation");
  map["./navigation"] = navigation;
  map["@/app/navigation"] = navigation;
  const researchState = load("@/app/research-state");
  map["./research-state"] = researchState;
  map["@/app/research-state"] = researchState;
  const research = load("@/app/research");
  map["./research"] = research;
  map["@/app/research"] = research;
  const session = load("@/app/session");
  map["./session"] = session;
  map["@/app/session"] = session;
  const researchHeader = load("@/app/research-header");
  map["./research-header"] = researchHeader;
  map["@/app/research-header"] = researchHeader;
  const researchSidebar = load("@/app/research-sidebar");
  map["./research-sidebar"] = researchSidebar;
  map["@/app/research-sidebar"] = researchSidebar;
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
  const statusBar = load("@/app/status-bar");
  map["./status-bar"] = statusBar;
  map["@/app/status-bar"] = statusBar;
  const menuCommands = load("@/app/menu-commands");
  map["./menu-commands"] = menuCommands;
  map["@/app/menu-commands"] = menuCommands;
  return map;
}

async function mountBrowse(t, control, { browseFetchOptions } = {}) {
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
    "@/components/ui/dropdown-menu": createDropdownMenuStub(),
    "@/features/peer/queries": {
      useStatus: () => ({
        data: {
          network: "atlas",
          peer: { activeCrawls: 0, neighbours: {}, networkId: "atlas123456789", boardPeers: 1 },
        },
      }),
    },
    "@/features/network/invitations": { InviteDialog: () => null, InviteSomeone: () => null },
    "@/features/computers/menu": {
      ComputersMenu: () =>
        createElement(
          "button",
          {
            type: "button",
            "data-testid": "computers-menu",
          },
          "This computer",
        ),
    },
    "@tanstack/react-router": {
      Link: ({ to, children, activeOptions, ...rest }) => createElement("a", { href: to, ...rest }, children),
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
  });
  const { ResearchProvider, useResearch } = modules["@/app/research"];
  const { ResearchHeader } = modules["@/app/research-header"];
  const { ResearchSidebar } = modules["@/app/research-sidebar"];
  const { BrowseScreen } = modules["@/features/browse/browse-screen"];
  const { MenuCommands } = modules["@/app/menu-commands"];
  const { StatusBar } = modules["@/app/status-bar"];

  let researchApi = null;
  function WorkspaceView() {
    const api = useResearch();
    researchApi = api;
    const { researches, activeResearchId, operationalView } = api;
    return createElement(
      "div",
      null,
      createElement(ResearchHeader),
      createElement(
        "div",
        null,
        createElement(ResearchSidebar),
        researches.map((item) => {
          const researchActive = operationalView === null && item.id === activeResearchId;
          return createElement(
            "div",
            { key: item.id, hidden: !researchActive },
            createElement(BrowseScreen, {
              researchId: item.id,
              browse: item.browse,
              active: researchActive && item.view === "browse",
            }),
            createElement(
              "div",
              { hidden: !(researchActive && item.view === "sql"), "data-view-kind": "sql" },
              `SQL:${item.sql.sql}`,
            ),
            createElement(
              "div",
              { hidden: !(researchActive && item.view === "agent"), "data-view-kind": "agent" },
              "AGENT",
            ),
          );
        }),
        operationalView !== null
          ? createElement("div", { "data-operational-view": operationalView }, `UTILITY:${operationalView}`)
          : null,
      ),
      createElement(StatusBar),
      createElement(MenuCommands, { scope }),
    );
  }

  await act(async () => {
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(ResearchProvider, { scope, browseFetchOptions }, createElement(WorkspaceView)),
      ),
    );
  });

  const visible = (el) => !el.closest("[hidden]");
  const inputs = () => [...document.querySelectorAll('input[aria-label="Address or query"]')].filter(visible);
  const input = () => {
    const all = inputs();
    assert.equal(all.length, 1, `Expected 1 visible omnibox input, found ${all.length}`);
    return all[0];
  };
  const headerInput = () =>
    document.querySelector("header")?.querySelector('input[aria-label="Address or query"]') ?? null;
  const toolbar = () =>
    [...document.querySelectorAll('[role="toolbar"][aria-label="Browse toolbar"]')].find(visible) ?? null;
  const toolbarInput = () =>
    toolbar()?.querySelector('input[aria-label="Address or query"]') ?? null;
  const form = () => [...document.querySelectorAll('form[role="search"]')].find(visible) ?? null;
  const button = (label) => {
    const match = [...document.querySelectorAll("button")]
      .filter(visible)
      .find((b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label);
    assert.ok(match, `Missing button ${label} in ${document.body.textContent}`);
    return match;
  };
  const submit = async (value) => {
    await act(async () => {
      const target = input();
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, value);
      target.dispatchEvent(new window.Event("input", { bubbles: true }));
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
    inputs,
    headerInput,
    toolbar,
    toolbarInput,
    button,
    submit,
    click,
    text,
    research: () => researchApi,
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
  assert.equal(history.canBack(state), true);
  assert.equal(history.canForward(state), false);

  state = history.pushHistory(state, "https://acme.example/pricing");
  assert.deepEqual(history.currentEntry(state), { input: "https://acme.example/pricing", tab: "content" });
  assert.equal(history.canBack(state), true);
  assert.equal(history.canForward(state), false);

  state = history.setHistoryTab(state, "rows");
  assert.deepEqual(history.currentEntry(state), { input: "https://acme.example/pricing", tab: "rows" });

  state = history.goBack(state);
  assert.deepEqual(history.currentEntry(state), { input: "pricing", tab: "content" });
  assert.equal(history.canBack(state), true);
  assert.equal(history.canForward(state), true);

  const atStartPage = history.goBack(state);
  assert.equal(history.currentEntry(atStartPage), null);
  assert.equal(history.canBack(atStartPage), false);
  assert.equal(history.canForward(atStartPage), true);
  assert.deepEqual(history.currentEntry(history.goForward(atStartPage)), { input: "pricing", tab: "content" });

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

test("the coverage stamp leaves a tile empty during handover even when every peer answers", () => {
  const { renderToStaticMarkup } = require("react-dom/server");
  const { CoverageStamp, parseCoverageMetrics } = loader({})("@/components/tile-meters");
  const stamp = (metrics) => renderToStaticMarkup(createElement(CoverageStamp, { metrics, tiles: 10 }));
  const warning = "1 computer is still handing over its pages, so some may be missing.";
  for (const captures of ["", " Coverage: 1 of 1 archived capture.", " Coverage: 99 of 100 archived captures. 1 awaiting indexing."]) {
    const reply = `1 of 1 peers answered.${captures}`;
    const partial = stamp(parseCoverageMetrics(`${reply} ${warning}`, true));
    assert.match(partial, /Partial/);
    assert.ok(partial.includes(warning));
    assert.equal(partial.split("bg-warning/20").length - 1, 1);
    const gap = captures.includes("awaiting");
    const ordinary = stamp(parseCoverageMetrics(reply, gap));
    assert.doesNotMatch(ordinary, /Partial/);
    if (gap) {
      assert.match(partial, /animate-\[owc-cell/);
      assert.match(ordinary, /animate-\[owc-cell/);
    } else {
      assert.equal(ordinary.split("bg-foreground/70").length - 1, 10);
    }
  }
});

test("URL candidate detection and coverage formatting match navigation rules", () => {
  const { detectUrlCandidate, formatCoverage, formatSqlCoverage, isMissingHolderError } = loader({})("@/features/browse/history");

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

  const warning = "1 computer is still handing over its pages, so some may be missing.";
  const segments = "Some computers that keep this site didn’t answer, so some pages may be missing.";
  const damaged = "A file for acme.example is damaged. Some pages may be missing. Unreadable text is NULL.";
  const moving = "Some computers are still moving data, so some pages may be missing.";
  const handingOver = formatSqlCoverage([`${damaged} ${segments} ${moving} ${warning}`, `${segments} ${warning}`].map((warnings) => ({
    coverage: `1 of 1 peers answered. Coverage: 1 of 1 archived capture. ${warnings}`,
    indexingUncertain: true,
  })));
  assert.equal(handingOver.uncertain, true);
  for (const notice of [damaged, segments, moving, warning]) {
    assert.ok(handingOver.text.split(notice).length === 2, handingOver.text);
  }
  const partial = formatCoverage({
    mode: "search",
    targetUrl: null,
    results: [],
    coverage: `2/3 indexers answered. ${damaged} ${segments} ${moving} ${warning}`,
    indexingUncertain: true,
    answered: 2,
    expected: 3,
    missing: ["news.example"],
    capturesReady: 97,
    capturesArchived: 100,
    elapsedMs: 12,
  });
  assert.equal(partial.uncertain, true);
  for (const notice of [damaged, segments, moving, warning]) {
    assert.ok(partial.text.split(notice).length === 2, partial.text);
  }
  assert.match(partial.text, /2\/3 indexers answered.*97 of 100 archived captures.*3 captures awaiting indexing.*Missing sites: news\.example/);
});

test("ResearchHeader stays on top, Browse owns its toolbar with Back to Start Page, and Ctrl+L from SQL focuses Browse without spawning a research", async (t) => {
  assert.equal(existsSync(path.join(__dirname, "../src/app/tab-strip.tsx")), false);
  assert.equal(existsSync(path.join(__dirname, "../src/app/tabs-state.ts")), false);
  assert.equal(existsSync(path.join(__dirname, "../src/app/tabs.tsx")), false);

  const queries = [];
  const hitA = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 4,
    snippet: "Transparent monthly plans for teams.",
  };
  const control = {
    query: async (input, _signal, scope) => {
      queries.push({ input, scope });
      return {
        mode: "search",
        targetUrl: null,
        results: [hitA],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 4,
        capturesArchived: 4,
        elapsedMs: 9,
      };
    },
  };

  const ui = await mountBrowse(t, control);
  assert.ok(document.querySelector('[role="tablist"][aria-label="Research view"]'));
  assert.equal(document.querySelectorAll('[role="tablist"][aria-label="Research view"] [role="tab"]').length, 3);
  assert.ok(document.querySelector('header [data-testid="computers-menu"]') === null);
  assert.ok(document.querySelector('footer [data-testid="computers-menu"]'));

  assert.ok(ui.headerInput() === null);
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.inputs().length, 1);

  const submitButton = () => document.querySelector('form[role="search"] button[type="submit"]');
  assert.equal(submitButton().textContent.trim(), "Go");
  await act(async () => {
    const target = ui.input();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, "pricing");
    target.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(submitButton().textContent.trim(), "Go");
  await act(async () => {
    const target = ui.input();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, "acme.example/pricing");
    target.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(submitButton().textContent.trim(), "Go");

  await ui.submit("pricing");
  assert.ok(ui.headerInput() === null);
  assert.ok(ui.toolbar());
  assert.equal(ui.button("Back").disabled, false);
  assert.equal(ui.button("Forward").disabled, true);
  assert.equal(ui.inputs().length, 1);
  assert.equal(ui.toolbarInput().value, "pricing");
  assert.ok(ui.button("Reload"));
  assert.match(ui.text(), /Acme Pricing/);

  await ui.click("Back");
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.inputs().length, 1);
  assert.equal(ui.input().value, "");

  await ui.menu("go-sql");
  assert.ok(ui.headerInput() === null);
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.inputs().length, 0);
  assert.equal(ui.research().researches.length, 1);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "l", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.research().researches.length, 1);
  assert.equal(ui.research().active.view, "browse");
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.inputs().length, 1);
  assert.ok(document.activeElement === ui.input());

  await ui.submit("plans");
  assert.match(ui.text(), /Acme Pricing/);
  assert.equal(ui.research().researches.length, 1);
  assert.deepEqual(
    queries.map((q) => q.input),
    ["pricing", "plans"],
  );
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
  assert.ok(ui.toolbar() === null);

  await ui.submit("pricing");
  assert.equal(ui.button("Back").disabled, false);
  assert.equal(ui.button("Forward").disabled, true);
  assert.match(ui.text(), /2 pages across 2 sites.*50\/50.*3\/3 peers/);
  assert.match(ui.text(), /Acme Pricing.*https:\/\/acme\.example\/pricing.*4 captures.*Transparent monthly plans/);
  assert.match(ui.text(), /Beta Plans.*https:\/\/beta\.example\/plans.*1 capture/);

  const firstResult = [...document.querySelectorAll("ul button")].find((b) => b.textContent.includes("Acme Pricing"));
  await act(async () => firstResult.click());
  assert.equal(ui.input().value, "https://acme.example/pricing");
  assert.match(ui.text(), /Timeline.*Capture now.*Acme Pricing/);
  assert.equal(ui.button("Content").getAttribute("aria-selected"), "true");
  assert.equal(ui.button("Links").getAttribute("aria-selected"), "false");
  assert.equal(ui.button("Rows").getAttribute("aria-selected"), "false");

  await ui.click("Links");
  assert.equal(ui.button("Links").getAttribute("aria-selected"), "true");
  await ui.click("Rows");
  assert.equal(ui.button("Rows").getAttribute("aria-selected"), "true");

  await ui.click("Capture now");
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

  await ui.menu("go-sql");
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.inputs().length, 0);
  assert.ok(document.querySelector("[hidden]"));
  await ui.menu("go-browse");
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

test("omnibar URL not in network triggers 1-page crawl and shows loading state until captured", async (t) => {
  const crawls = [];
  let resolveCrawl = null;
  let resolvePoll = null;
  let queryCalls = 0;
  const hit = {
    url: "https://acme.example/terms",
    site: "acme.example",
    title: "Acme Terms",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };
  const control = {
    query: async () => {
      queryCalls += 1;
      if (queryCalls === 1) {
        return {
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
        };
      }
      if (queryCalls === 2) {
        return new Promise((resolve) => {
          resolvePoll = resolve;
        });
      }
      return {
        mode: "navigation",
        targetUrl: "https://acme.example/terms",
        results: [hit],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 1,
        capturesArchived: 1,
        elapsedMs: 5,
      };
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
      return new Promise((resolve) => {
        resolveCrawl = resolve;
      });
    },
  };

  const ui = await mountBrowse(t, control, {
    browseFetchOptions: { pollDelaysMs: [1], timeoutMs: 5000 },
  });
  await ui.submit("acme.example/terms");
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
  assert.doesNotMatch(ui.text(), /No captures found for this URL/);
  assert.match(ui.text(), /Requesting capture…/);
  assert.match(ui.text(), /https:\/\/acme\.example\/terms/);

  await act(async () => {
    resolveCrawl();
    await new Promise((resolve) => setTimeout(resolve, 10));
  });
  assert.match(ui.text(), /Capturing page…/);
  assert.doesNotMatch(ui.text(), /No captures found for this URL/);
  assert.ok(resolvePoll);

  await act(async () => {
    resolvePoll({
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
    });
    await new Promise((resolve) => setTimeout(resolve, 15));
  });

  assert.match(ui.text(), /Acme Terms/);
  assert.equal(ui.input().value, "https://acme.example/terms");
  assert.ok(document.querySelector('aside[aria-label="Capture timeline"]'));
});

test("failed query discards prior results and missing holder on omnibar URL auto-fetches while text query shows error", async (t) => {
  const crawls = [];
  let mode = "serp";
  let missingPolls = 0;
  const hit = {
    url: "https://acme.example/terms",
    site: "acme.example",
    title: "Acme Terms",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };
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
        if (input === "acme.example/terms" && missingPolls >= 2) {
          return {
            mode: "navigation",
            targetUrl: hit.url,
            results: [hit],
            coverage: "1/1 indexers answered",
            indexingUncertain: false,
            answered: 1,
            expected: 1,
            missing: [],
            capturesReady: 1,
            capturesArchived: 1,
            elapsedMs: 4,
          };
        }
        if (input === "acme.example/terms") {
          missingPolls += 1;
        }
        throw new Error(`0 of 1 peers answered; no holder could be read for ${input}`);
      }
      throw new Error("peer connection lost");
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
    },
  };

  const ui = await mountBrowse(t, control, {
    browseFetchOptions: { pollDelaysMs: [1], timeoutMs: 5000 },
  });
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
  assert.equal(crawls.length, 0);

  await ui.submit("acme.example/terms");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 25));
  });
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
  assert.match(ui.text(), /Acme Terms/);
  assert.equal(ui.input().value, "https://acme.example/terms");
});

test("auto-fetch handles requestCrawl failure with retry, timeout fallback, cancellation rollback, and clicked uncaptured links", async (t) => {
  const crawls = [];
  let failCrawl = true;
  let queryBehavior = "empty";
  let missNextPageB = false;
  let crawlDeferred = null;
  const pageA = {
    url: "https://alpha.example/",
    site: "alpha.example",
    title: "Alpha Home",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };
  const pageB = {
    url: "https://beta.example/doc",
    site: "beta.example",
    title: "Beta Doc",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };

  const control = {
    query: async (input) => {
      if (input === pageA.url) {
        return {
          mode: "navigation",
          targetUrl: pageA.url,
          results: [pageA],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          answered: 1,
          expected: 1,
          missing: [],
          capturesReady: 1,
          capturesArchived: 1,
          elapsedMs: 4,
        };
      }
      if (missNextPageB && input === pageB.url) {
        missNextPageB = false;
        return {
          mode: "navigation",
          targetUrl: pageB.url,
          results: [],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          answered: 1,
          expected: 1,
          missing: [],
          capturesReady: 0,
          capturesArchived: 0,
          elapsedMs: 4,
        };
      }
      if (queryBehavior === "found") {
        return {
          mode: "navigation",
          targetUrl: pageB.url,
          results: [pageB],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          answered: 1,
          expected: 1,
          missing: [],
          capturesReady: 1,
          capturesArchived: 1,
          elapsedMs: 4,
        };
      }
      return {
        mode: "navigation",
        targetUrl: pageB.url,
        results: [],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 0,
        capturesArchived: 0,
        elapsedMs: 4,
      };
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
      if (failCrawl) {
        throw new Error("no dispatcher available");
      }
      if (crawlDeferred) {
        return new Promise((resolve) => {
          crawlDeferred = resolve;
        });
      }
    },
  };

  const ui = await mountBrowse(t, control, {
    browseFetchOptions: { pollDelaysMs: [1], timeoutMs: 20 },
  });

  await ui.submit(pageB.url);
  assert.match(ui.text(), /Could not fetch page/);
  assert.match(ui.text(), /no dispatcher available/);
  assert.equal(crawls.length, 1);

  failCrawl = false;
  queryBehavior = "found";
  await ui.click("Try again");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.match(ui.text(), /Beta Doc/);

  await ui.submit(pageA.url);
  assert.match(ui.text(), /Alpha Home/);

  queryBehavior = "empty";
  crawlDeferred = true;
  await ui.submit(pageB.url);
  assert.match(ui.text(), /Requesting capture…/);
  await ui.click("Cancel");
  assert.match(ui.text(), /Alpha Home/);
  assert.equal(ui.input().value, pageA.url);

  crawlDeferred = null;
  await ui.submit(pageB.url);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 40));
  });
  assert.match(ui.text(), /Still waiting for a capture/);
  assert.match(ui.text(), /Capture requested for this page/);
  assert.ok(ui.button("Refresh"));
  assert.ok(ui.button("Capture again"));

  const crawlsBeforeLink = crawls.length;
  queryBehavior = "found";
  missNextPageB = true;
  await act(async () => {
    ui.research().openBrowseUrl(ui.research().activeResearchId, pageB.url);
    await new Promise((resolve) => setTimeout(resolve, 25));
  });
  assert.equal(crawls.length, crawlsBeforeLink + 1);
  assert.match(ui.text(), /Beta Doc/);

  queryBehavior = "empty";
  const crawlsBeforeHistory = crawls.length;
  await ui.click("Back");
  assert.match(ui.text(), /Alpha Home/);
  await ui.click("Forward");
  assert.equal(crawls.length, crawlsBeforeHistory);
  assert.match(ui.text(), /No captures found for this URL/);

  queryBehavior = "found";
  await ui.click("Capture this page");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 25));
  });
  assert.equal(crawls.length, crawlsBeforeHistory + 1);
  assert.match(ui.text(), /Beta Doc/);
});

test("Ctrl+L on SQL tab opens a new Browse Start Page that auto-fetches an uncaptured URL", async (t) => {
  const crawls = [];
  let queryCalls = 0;
  const hit = {
    url: "https://fresh.example/news",
    site: "fresh.example",
    title: "Fresh News",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };
  const control = {
    query: async () => {
      queryCalls += 1;
      if (queryCalls === 1) {
        return {
          mode: "navigation",
          targetUrl: hit.url,
          results: [],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          answered: 1,
          expected: 1,
          missing: [],
          capturesReady: 0,
          capturesArchived: 0,
          elapsedMs: 4,
        };
      }
      return {
        mode: "navigation",
        targetUrl: hit.url,
        results: [hit],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 1,
        capturesArchived: 1,
        elapsedMs: 4,
      };
    },
    requestCrawl: async (scope, request) => {
      crawls.push({ scope, request });
    },
  };

  const ui = await mountBrowse(t, control, {
    browseFetchOptions: { pollDelaysMs: [1], timeoutMs: 5000 },
  });
  await ui.menu("go-sql");
  assert.equal(ui.inputs().length, 0);
  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "l", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.ok(document.activeElement === ui.input());
  await ui.submit("fresh.example/news");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.equal(crawls.length, 1);
  assert.equal(crawls[0].request.from, hit.url);
  assert.match(ui.text(), /Fresh News/);
});

test("navigation order, shortcuts, default redirect and native Go menu match Browse-first layout", () => {
  const { destinations } = loader({})("@/app/navigation");
  assert.deepEqual(
    destinations.map(({ command, to, label, key }) => ({ command, to, label, key })),
    [
      { command: "go-browse", to: "/browse", label: "Browse", key: "1" },
      { command: "go-sql", to: "/sql", label: "SQL", key: "2" },
      { command: "go-agent", to: "/agent", label: "Agent", key: "3" },
      { command: "go-crawls", to: "/crawls", label: "Crawls", key: "4" },
      { command: "go-logs", to: "/logs", label: "Logs", key: "6" },
      { command: "go-network", to: "/network", label: "Network", key: "7" },
      { command: "go-views", to: "/views", label: "Views", key: "8" },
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
    "@/features/query/query-screen": {},
    "@/features/views/views-screen": {},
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

test("omnibox clear stays clickable on loaded page, Escape and blur restore URL, and cancellation keeps previous view without error", async (t) => {
  let pendingResolve = null;
  const hitA = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 2,
    snippet: "Plans.",
  };

  const control = {
    query: (input, signal) => {
      if (input === "slow lookup") {
        return new Promise((resolve, reject) => {
          pendingResolve = resolve;
          signal?.addEventListener("abort", () => reject(new Error("aborted")));
        });
      }
      return Promise.resolve({
        mode: "navigation",
        targetUrl: hitA.url,
        results: [hitA],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 2,
        capturesArchived: 2,
        elapsedMs: 5,
      });
    },
  };

  const ui = await mountBrowse(t, control);

  await act(async () => {
    const target = ui.input();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, "slow lookup");
    target.dispatchEvent(new window.Event("input", { bubbles: true }));
    document
      .querySelector('form[role="search"]')
      .dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.ok(ui.button("Cancel query"));
  await ui.click("Cancel query");
  assert.doesNotMatch(ui.text(), /Could not complete lookup/);
  assert.ok(ui.toolbar() === null);
  assert.equal(ui.input().value, "slow lookup");

  await ui.submit(hitA.url);
  assert.match(ui.text(), /Acme Pricing/);
  assert.equal(ui.button("Reload").getAttribute("title"), "Reload saved page");

  const barInput = ui.toolbarInput();
  await act(async () => {
    barInput.focus();
  });
  const clearBtn = ui.button("Clear");
  await act(async () => {
    const mousedown = new window.MouseEvent("mousedown", { bubbles: true, cancelable: true });
    clearBtn.dispatchEvent(mousedown);
    assert.equal(mousedown.defaultPrevented, true);
    clearBtn.click();
  });
  assert.equal(barInput.value, "");

  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(barInput, "edited text");
    barInput.dispatchEvent(new window.Event("input", { bubbles: true }));
    barInput.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.equal(barInput.value, hitA.url);
  assert.ok(document.activeElement !== barInput);

  await act(async () => {
    barInput.focus();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(barInput, "dirty draft");
    barInput.dispatchEvent(new window.Event("input", { bubbles: true }));
    barInput.blur();
  });
  assert.equal(barInput.value, hitA.url);

  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(barInput, "slow lookup");
    barInput.dispatchEvent(new window.Event("input", { bubbles: true }));
    document
      .querySelector('form[role="search"]')
      .dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.doesNotMatch(ui.text(), /Could not complete lookup/);
  assert.match(ui.text(), /Acme Pricing/);
  assert.equal(barInput.value, hitA.url);
  assert.ok(pendingResolve);
});

test("multiple mounted Browse tabs produce unique page-tab and page-panel DOM IDs", async (t) => {
  const hitA = {
    url: "https://acme.example/a",
    site: "acme.example",
    title: "Page A",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "",
  };
  const hitB = {
    url: "https://acme.example/b",
    site: "acme.example",
    title: "Page B",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "",
  };

  const ui = await mountBrowse(t, {
    query: async (input) => ({
      mode: "navigation",
      targetUrl: input,
      results: [input.endsWith("/b") ? hitB : hitA],
      coverage: "1/1 indexers answered",
      indexingUncertain: false,
      answered: 1,
      expected: 1,
      missing: [],
      capturesReady: 1,
      capturesArchived: 1,
      elapsedMs: 4,
    }),
  });

  await ui.submit(hitA.url);
  await act(async () => {
    ui.research().newResearch();
  });
  await ui.submit(hitB.url);

  const pageTabIds = [...document.querySelectorAll('[role="tablist"][aria-label="Page views"] [role="tab"]')].map(
    (el) => el.id,
  );
  assert.equal(pageTabIds.length, 6);
  assert.equal(new Set(pageTabIds).size, 6);

  const panelIds = [...document.querySelectorAll('[id*="-page-panel-"][role="tabpanel"]')].map((el) => el.id);
  assert.equal(panelIds.length, 2);
  assert.equal(new Set(panelIds).size, 2);

  await act(async () => {
    ui.research().selectResearch(ui.research().researches[0].id);
  });
  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "l", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.ok(document.activeElement === ui.toolbarInput());
  assert.equal(ui.toolbarInput().value, hitA.url);
});
