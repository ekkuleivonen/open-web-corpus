const assert = require("node:assert/strict");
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
      return createElement(
        MenuContext.Provider,
        { value: { open: isOpen, setOpen } },
        createElement("div", { "data-slot": "dropdown-menu" }, children),
      );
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

function loadWorkspaceModules(imports = {}) {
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
  const tabsState = load("@/app/tabs-state");
  map["./tabs-state"] = tabsState;
  map["@/app/tabs-state"] = tabsState;
  const tabs = load("@/app/tabs");
  map["./tabs"] = tabs;
  map["@/app/tabs"] = tabs;
  const session = load("@/app/session");
  map["./session"] = session;
  map["@/app/session"] = session;
  const tabStrip = load("@/app/tab-strip");
  map["./tab-strip"] = tabStrip;
  map["@/app/tab-strip"] = tabStrip;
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

async function mountWorkspace(t, control, { activeCrawls = 0 } = {}) {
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

  const scope = { generation: 5, networkId: "atlas" };
  let menuListener = () => {};
  const controlWithDefaults = {
    sql: async () => ({
      columns: [],
      rows: [],
      coverage: "1/1 indexers answered",
      indexingUncertain: false,
      elapsedMs: 1,
    }),
    query: async () => ({
      mode: "search",
      targetUrl: null,
      results: [],
      coverage: "1/1 indexers answered",
      indexingUncertain: false,
      answered: 1,
      expected: 1,
      missing: [],
      capturesReady: 0,
      capturesArchived: 0,
      elapsedMs: 4,
    }),
    listViews: async () => [],
    ...control,
  };

  const modules = loadWorkspaceModules({
    "@/lib/control": { control: controlWithDefaults },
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
          peer: { activeCrawls, neighbours: {}, networkId: "atlas123456789", boardPeers: 1 },
        },
      }),
    },
    "@/features/network/network-switcher": {
      NetworkSwitcher: () =>
        createElement(
          "button",
          {
            type: "button",
            "data-testid": "network-switcher",
          },
          "This computer",
        ),
    },
    "@tanstack/react-router": {
      Link: ({ to, children, ...rest }) => createElement("a", { href: to, ...rest }, children),
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
  });

  const { TabsProvider, useTabs } = modules["@/app/tabs"];
  const { TabStrip } = modules["@/app/tab-strip"];
  const { BrowseScreen } = modules["@/features/browse/browse-screen"];
  const { MenuCommands } = modules["@/app/menu-commands"];
  const { StatusBar } = modules["@/app/status-bar"];
  const session = modules["@/app/session"];
  session.newCrawlSheet.set(null);

  function Harness() {
    const { tabs, activeId, setSqlText, runSql, convertSqlTabToBrowse } = useTabs();
    return createElement(
      "div",
      null,
      createElement(TabStrip),
      tabs.map((tab) => {
        const active = tab.id === activeId;
        if (tab.kind === "browse") {
          return createElement(BrowseScreen, { key: tab.id, tab, active });
        }
        if (tab.kind === "sql") {
          return createElement(
            "section",
            { key: tab.id, hidden: !active, "data-sql-tab": tab.id },
            tab.fromStartPage && tab.run.status === "idle"
              ? createElement(
                  "button",
                  { type: "button", onClick: () => convertSqlTabToBrowse(tab.id) },
                  "Switch to Browse",
                )
              : null,
            createElement(
              "button",
              { type: "button", onClick: () => runSql(tab.id) },
              `Run ${tab.id}`,
            ),
            createElement("textarea", {
              "aria-label": `SQL editor ${tab.id}`,
              value: tab.sql,
              onChange: (event) => setSqlText(tab.id, event.target.value),
            }),
            createElement("pre", { "data-sql-preview": tab.id }, tab.sql),
          );
        }
        return createElement(
          "section",
          { key: tab.id, hidden: !active, "data-utility-tab": tab.view },
          `Utility view: ${tab.view}`,
        );
      }),
      createElement(StatusBar),
      createElement(MenuCommands, { scope }),
    );
  }

  await act(async () => {
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(TabsProvider, { scope }, createElement(Harness)),
      ),
    );
  });

  const visible = (el) => !el.closest("[hidden]");
  const button = (label) => {
    const match = [...document.querySelectorAll("button")]
      .filter(visible)
      .find((b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label);
    assert.ok(match, `Missing button "${label}" in: ${document.body.textContent}`);
    return match;
  };
  const menuItem = (label) => {
    const match = [...document.querySelectorAll('[role="menuitem"]')].find((item) =>
      item.textContent.includes(label),
    );
    assert.ok(match, `Missing menuitem "${label}"`);
    return match;
  };
  const click = (label) => act(async () => button(label).click());
  const clickMenuItem = (label) => act(async () => menuItem(label).click());
  const tabElements = () => [...document.querySelectorAll('[role="tablist"][aria-label="Workspace tabs"] [role="tab"]')];
  const tabStrip = () => document.querySelector('[role="tablist"][aria-label="Workspace tabs"]');
  const headerInput = () =>
    document.querySelector("header")?.querySelector('input[aria-label="Address or query"]') ?? null;
  const browseToolbar = () =>
    [...document.querySelectorAll('[role="toolbar"][aria-label="Browse toolbar"]')].find(visible) ?? null;
  const activeInputs = () => [...document.querySelectorAll('input[aria-label="Address or query"]')].filter(visible);
  const activeInput = () => {
    const all = activeInputs();
    assert.equal(all.length, 1, `Expected 1 visible omnibox input, got ${all.length}`);
    return all[0];
  };
  const submitOmnibox = async (value) => {
    await act(async () => {
      const target = activeInput();
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, value);
      target.dispatchEvent(new window.Event("input", { bubbles: true }));
    });
    await act(async () => {
      [...document.querySelectorAll('form[role="search"]')]
        .find(visible)
        .dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
    });
  };

  return {
    scope,
    window,
    session,
    button,
    menuItem,
    click,
    clickMenuItem,
    tabElements,
    tabStrip,
    headerInput,
    browseToolbar,
    activeInputs,
    activeInput,
    submitOmnibox,
    menu: (id) => act(async () => menuListener(id)),
    text: () => document.body.textContent,
  };
}

test("tabs-state reducer manages creation, conversion, singleton utilities, last-tab invariant and derived titles", () => {
  const tabsState = loader({})("@/app/tabs-state");

  let state = tabsState.createInitialTabsState("tab-1");
  assert.equal(state.tabs.length, 1);
  assert.equal(state.activeId, "tab-1");
  assert.equal(tabsState.isBlankBrowseTab(state.tabs[0]), true);
  assert.equal(tabsState.tabTitle(state.tabs[0]), "New tab");

  state = tabsState.tabsReducer(state, { type: "open-sql", id: "tab-2", sql: "SELECT * FROM dom LIMIT 10" });
  assert.equal(state.tabs.length, 2);
  assert.equal(state.activeId, "tab-2");
  assert.equal(tabsState.tabTitle(state.tabs[1]), "SQL · dom");

  state = tabsState.tabsReducer(state, { type: "sql-set-text", id: "tab-2", sql: "SELECT 1" });
  assert.equal(tabsState.tabTitle(state.tabs[1]), "SQL");

  state = tabsState.tabsReducer(state, { type: "open-sql", id: "tab-3" });
  assert.equal(tabsState.tabTitle(state.tabs[2]), "SQL · hosts");

  state = tabsState.tabsReducer(state, { type: "convert-blank-to-sql", id: "tab-1", sql: "SELECT * FROM captures" });
  assert.equal(state.tabs[0].kind, "sql");
  assert.equal(tabsState.tabTitle(state.tabs[0]), "SQL · captures");

  state = tabsState.tabsReducer(state, { type: "open-browse", id: "tab-4", initialInput: "pricing" });
  assert.equal(tabsState.isBlankBrowseTab(state.tabs[3]), false);
  assert.equal(tabsState.tabTitle(state.tabs[3]), "pricing");

  state = tabsState.tabsReducer(state, {
    type: "browse-resolve",
    id: "tab-4",
    view: {
      kind: "page",
      input: "https://acme.example/pricing",
      reply: {
        mode: "navigation",
        targetUrl: "https://acme.example/pricing",
        results: [],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 1,
        capturesArchived: 1,
        elapsedMs: 5,
      },
      hit: {
        url: "https://acme.example/pricing",
        site: "acme.example",
        title: "Acme Pricing",
        format: "html",
        observedAt: "2026-12-20T10:00:00Z",
        captures: 1,
        snippet: "",
      },
    },
    draft: "https://acme.example/pricing",
  });
  assert.equal(tabsState.tabTitle(state.tabs[3]), "Acme Pricing");

  state = tabsState.tabsReducer(state, { type: "open-utility", id: "tab-5", view: "crawls" });
  assert.equal(state.tabs.length, 5);
  assert.equal(state.activeId, "tab-5");
  assert.equal(tabsState.tabTitle(state.tabs[4]), "Crawls");

  state = tabsState.tabsReducer(state, { type: "select", id: "tab-4" });
  state = tabsState.tabsReducer(state, { type: "open-utility", id: "tab-6", view: "crawls" });
  assert.equal(state.tabs.length, 5);
  assert.equal(state.activeId, "tab-5");

  for (const [view, label] of [
    ["peer", "My fleet"],
    ["logs", "Logs"],
    ["network", "Network"],
  ]) {
    assert.equal(tabsState.tabTitle(tabsState.createUtilityTab("u", view)), label);
  }

  state = tabsState.tabsReducer(state, { type: "close", id: "tab-5", replacementId: "tab-7" });
  assert.equal(state.tabs.length, 4);
  assert.equal(state.activeId, "tab-4");

  state = { tabs: [tabsState.createSqlTab("only-sql")], activeId: "only-sql" };
  state = tabsState.tabsReducer(state, { type: "close", id: "only-sql", replacementId: "fresh-1" });
  assert.equal(state.tabs.length, 1);
  assert.equal(state.activeId, "fresh-1");
  assert.equal(state.tabs[0].kind, "browse");
  assert.equal(tabsState.isBlankBrowseTab(state.tabs[0]), true);
  assert.equal(tabsState.tabTitle(state.tabs[0]), "New tab");
});

test("single tab keeps top tab strip visible with no Browse toolbar on Start Page or SQL, and SQL switcher converts tab in place", async (t) => {
  const ui = await mountWorkspace(t, {});

  assert.ok(ui.tabStrip());
  assert.equal(ui.tabElements().length, 1);
  assert.equal(ui.tabElements()[0].textContent.trim(), "New tab");
  assert.equal(ui.headerInput(), null);
  assert.equal(ui.browseToolbar(), null);
  assert.ok(ui.activeInput());
  const modeGroup = document.querySelector('[role="group"][aria-label="New tab mode"]');
  assert.ok(modeGroup);
  assert.equal(ui.button("Browse").getAttribute("aria-pressed"), "true");
  assert.equal(ui.button("SQL").getAttribute("aria-pressed"), "false");

  await ui.click("SQL");

  assert.equal(ui.tabElements().length, 1);
  assert.equal(ui.tabElements()[0].textContent.trim(), "SQL · hosts");
  assert.ok(document.querySelector('[data-sql-tab="tab-1"]'));
  assert.equal(ui.headerInput(), null);
  assert.equal(ui.browseToolbar(), null);
  assert.equal(ui.activeInputs().length, 0);

  await ui.click("Switch to Browse");
  assert.equal(ui.tabElements().length, 1);
  assert.equal(ui.tabElements()[0].textContent.trim(), "New tab");
  assert.equal(ui.headerInput(), null);
  assert.equal(ui.browseToolbar(), null);
  assert.ok(document.querySelector('[role="group"][aria-label="New tab mode"]'));
});

test("non-empty Start Page draft opens SQL in a new tab instead of discarding the draft", async (t) => {
  const ui = await mountWorkspace(t, {});

  await act(async () => {
    const target = ui.activeInput();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(target, "my unfinished search");
    target.dispatchEvent(new window.Event("input", { bubbles: true }));
  });

  await ui.click("SQL");

  assert.equal(ui.tabElements().length, 2);
  assert.equal(ui.tabElements()[0].textContent.trim(), "New tab");
  assert.equal(ui.tabElements()[1].textContent.trim(), "SQL · hosts");
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");

  await act(async () => ui.tabElements()[0].click());
  assert.equal(ui.activeInput().value, "my unfinished search");
});

test("right-clicking + opens New Tab kind menu, reveals tab strip, and operations menu opens singleton utility tabs", async (t) => {
  const ui = await mountWorkspace(t, {}, { activeCrawls: 2 });

  const plusButton = ui.button("New tab");
  await act(async () => {
    plusButton.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  });

  const newTabItems = [...document.querySelectorAll('[role="menuitem"]')].map((el) => el.textContent.trim());
  assert.deepEqual(newTabItems, ["New Browse tabCtrl+T", "New SQL tab", "New Agent tab"]);

  await ui.clickMenuItem("New SQL tab");

  assert.equal(ui.tabElements().length, 2);
  assert.equal(ui.tabElements()[0].textContent.trim(), "New tab");
  assert.equal(ui.tabElements()[1].textContent.trim(), "SQL · hosts");
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");

  const menuButton = ui.button("Menu (2 crawls running)");
  assert.equal(menuButton.getAttribute("title"), "Menu (2 crawls running)");
  await act(async () => menuButton.click());
  const opsItems = [...document.querySelectorAll('[role="menuitem"]')].map((el) => el.textContent.trim());
  assert.equal(opsItems.some((item) => item.includes("Crawls") && item.includes("2")), true);
  assert.equal(opsItems.some((item) => item.includes("My fleet")), true);
  assert.equal(opsItems.some((item) => item.includes("Logs")), true);
  assert.equal(opsItems.some((item) => item.includes("Network")), true);
  assert.equal(opsItems.some((item) => item.includes("New crawl request…")), true);
  assert.equal(opsItems.some((item) => item.includes("Browse")), false);
  assert.equal(opsItems.some((item) => item.includes("SQL")), false);

  await ui.clickMenuItem("Network");
  assert.equal(ui.tabElements().length, 3);
  assert.equal(ui.tabElements()[2].textContent.trim(), "Network");
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");

  await act(async () => ui.tabElements()[0].click());
  assert.equal(ui.tabElements()[0].getAttribute("aria-selected"), "true");

  await act(async () => ui.button("Menu (2 crawls running)").click());
  await ui.clickMenuItem("Network");
  assert.equal(ui.tabElements().length, 3);
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");
});

test("Ctrl+L on SQL tab opens a new Browse Start Page without destroying the SQL tab", async (t) => {
  const queries = [];
  const ui = await mountWorkspace(t, {
    query: async (input) => {
      queries.push(input);
      return {
        mode: "search",
        targetUrl: null,
        results: [
          {
            url: "https://books.toscrape.com/",
            site: "books.toscrape.com",
            title: "Books to Scrape",
            format: "html",
            observedAt: "2026-12-20T10:00:00Z",
            captures: 2,
            snippet: "A sandbox bookstore.",
          },
        ],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 2,
        capturesArchived: 2,
        elapsedMs: 6,
      };
    },
  });

  await ui.click("SQL");
  assert.ok(document.querySelector('[data-sql-tab="tab-1"]'));
  assert.equal(ui.activeInputs().length, 0);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "l", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 2);
  assert.equal(ui.tabElements()[1].textContent.trim(), "New tab");
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.activeInput());

  await ui.submitOmnibox("books");

  assert.deepEqual(queries, ["books"]);
  assert.equal(ui.tabElements().length, 2);
  assert.equal(ui.tabElements()[0].textContent.trim(), "SQL · hosts");
  assert.equal(ui.tabElements()[1].textContent.trim(), "books");
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");
  assert.ok(ui.browseToolbar());
  assert.match(ui.text(), /Books to Scrape/);

  await act(async () => ui.tabElements()[0].click());
  assert.equal(document.querySelector('[data-sql-tab="tab-1"]').hidden, false);
  assert.equal(ui.browseToolbar(), null);
  assert.match(document.querySelector('[data-sql-preview="tab-1"]').textContent, /FROM hosts/);
});

test("Open in SQL from Browse Rows opens a new SQL tab beside the Browse tab without clobbering existing SQL tabs", async (t) => {
  const sql = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "Plans.",
  };

  const ui = await mountWorkspace(t, {
    query: async () => ({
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
    }),
    sql: async (query) => {
      if (query === sql.timelineSql(hit.site, hit.url, 0)) {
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
              40,
              512,
              true,
              "hash-1",
              hit.url,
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
      if (query === sql.documentContentSql(hit.site, "cap-1")) {
        return {
          columns: [],
          rows: [["<h1>Pricing</h1>", null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (query === sql.rowCountSql(hit.site, "cap-1", "dom")) {
        return { columns: [], rows: [[1]], coverage: "1/1 indexers answered", indexingUncertain: false, elapsedMs: 2 };
      }
      if (query === sql.rowCountSql(hit.site, "cap-1", "json")) {
        return { columns: [], rows: [[0]], coverage: "1/1 indexers answered", indexingUncertain: false, elapsedMs: 2 };
      }
      if (query === sql.domRowsSql(hit.site, "cap-1", 0, 100)) {
        return {
          columns: [],
          rows: [[0, 0, "element", "h1", "{}", "Pricing"]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      return { columns: [], rows: [], coverage: "1/1 indexers answered", indexingUncertain: false, elapsedMs: 1 };
    },
  });

  await ui.submitOmnibox(hit.url);
  assert.match(ui.text(), /Acme Pricing/);
  await ui.click("Rows");
  assert.match(ui.text(), /Pricing/);

  await ui.click("Open in SQL");

  assert.equal(ui.tabElements().length, 2);
  assert.equal(ui.tabElements()[0].textContent.trim(), "Acme Pricing");
  assert.equal(ui.tabElements()[1].textContent.trim(), "SQL · captures");
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");
  const sqlPreview = document.querySelector('[data-sql-preview="tab-2"]');
  assert.ok(sqlPreview);
  assert.match(sqlPreview.textContent, /JOIN dom e USING \(capture_id\)/);

  await act(async () => ui.tabElements()[0].click());
  await ui.click("Open in SQL");
  assert.equal(ui.tabElements().length, 3);
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");
});

test("keyboard shortcuts open, close and focus tabs cleanly including last-tab reset", async (t) => {
  const ui = await mountWorkspace(t, {});

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "t", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 2);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "w", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 1);

  await ui.click("SQL");
  assert.ok(document.querySelector('[data-sql-tab="tab-1"]'));

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "w", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 1);
  assert.equal(ui.tabElements()[0].textContent.trim(), "New tab");
  assert.equal(ui.headerInput(), null);
  assert.equal(ui.browseToolbar(), null);
  assert.ok(document.querySelector('[role="group"][aria-label="New tab mode"]'));

  await ui.click("New tab");
  assert.equal(ui.tabElements().length, 2);
  const closeButtons = ui.tabStrip().querySelectorAll('button[aria-label="Close New tab"]');
  assert.equal(closeButtons.length, 2);
  assert.equal(closeButtons[0].tabIndex, -1);
  await act(async () => closeButtons[1].click());
  assert.equal(ui.tabElements().length, 1);

  await ui.click("New tab");
  assert.equal(ui.tabElements().length, 2);
  await act(async () => {
    ui.tabElements()[1].dispatchEvent(new window.MouseEvent("auxclick", { button: 1, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 1);
});

test("tablist supports ArrowLeft, ArrowRight, Home, End, Ctrl+Tab, Ctrl+Shift+Tab and restores focus on close", async (t) => {
  const ui = await mountWorkspace(t, {});

  await act(async () => {
    ui.button("New tab").dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
  });
  await ui.clickMenuItem("New SQL tab");
  await ui.click("Menu");
  await ui.clickMenuItem("Network");

  assert.equal(ui.tabElements().length, 3);
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");
  assert.ok(ui.tabStrip().querySelector('button[aria-label="Close SQL · hosts"]'));
  assert.ok(ui.tabStrip().querySelector('button[aria-label="Close Network"]'));

  await act(async () => {
    ui.tabElements()[2].focus();
    ui.tabElements()[2].dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.tabElements()[1]);

  await act(async () => {
    ui.tabElements()[1].dispatchEvent(new window.KeyboardEvent("keydown", { key: "Home", bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements()[0].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.tabElements()[0]);

  await act(async () => {
    ui.tabElements()[0].dispatchEvent(new window.KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.tabElements()[2]);

  await act(async () => {
    ui.tabElements()[2].dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements()[0].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.tabElements()[0]);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Tab", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements()[1].getAttribute("aria-selected"), "true");

  await act(async () => {
    window.dispatchEvent(
      new window.KeyboardEvent("keydown", { key: "Tab", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }),
    );
  });
  assert.equal(ui.tabElements()[0].getAttribute("aria-selected"), "true");

  await act(async () => {
    const closeBtn = ui.tabStrip().querySelector('button[aria-label="Close New tab"]');
    closeBtn.focus();
    closeBtn.click();
  });
  assert.equal(ui.tabElements().length, 2);
  assert.ok(document.activeElement === ui.tabElements()[0]);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "t", ctrlKey: true, bubbles: true, cancelable: true }));
  });
  assert.equal(ui.tabElements().length, 3);
  assert.equal(ui.tabElements()[2].getAttribute("aria-selected"), "true");
  assert.ok(document.activeElement === ui.activeInput());
});

test("SQL tab shows running spinner and inactive error dot, and QueryScreen hides starter cards when prefilled", async (t) => {
  let rejectSql;
  const ui = await mountWorkspace(t, {
    sql: () =>
      new Promise((_resolve, reject) => {
        rejectSql = reject;
      }),
  });

  await ui.click("SQL");
  await ui.click("New tab");
  await act(async () => ui.tabElements()[0].click());

  await act(async () => {
    ui.button("Run tab-1").click();
  });
  assert.ok(ui.tabElements()[0].querySelector('[data-loading-tiles="true"]'));

  await act(async () => ui.tabElements()[1].click());
  await act(async () => {
    rejectSql(new Error("syntax error"));
  });
  assert.ok(ui.tabElements()[0].querySelector('[aria-label="Query failed"]'));
});

test("QueryScreen renders slim toolbar with Browse back-switch for Start Page SQL tab and hides starters when prefilled", async (t) => {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const load = loader({});
  const tabsState = load("@/app/tabs-state");
  const { createStore } = load("@/lib/store");
  const queryScreenMod = loader({
    "@/app/session": { queryDraft: createStore(null) },
    "@/app/tabs": { useOptionalTabs: () => null },
    "@/app/tabs-state": tabsState,
    "@/lib/native": { isMac: false, shortcut: (key) => `Ctrl+${key}` },
    "@tanstack/react-router": { Link: ({ children }) => createElement("a", null, children) },
    "./resizable": load("@/components/layout/resizable"),
    "./queries": { useTables: () => ({ data: [] }) },
    "@/features/views/queries": { useViews: () => ({ data: [], error: null }) },
    "@/features/views/save-view-dialog": { SaveViewDialog: () => null },
    "./query-progress": { QueryProgress: () => null },
    "./results-table": { ResultsTable: () => null },
    "./run": {
      queryRun: createStore({ status: "idle", id: 0 }),
      runQuery: () => {},
      cancelQuery: () => {},
      clearQuery: () => {},
    },
    "./sql-editor": { SqlEditor: () => createElement("div", { "data-editor": "true" }) },
    "./sql-templates": load("@/features/query/sql-templates"),
    "./table-browser": { TableBrowser: () => createElement("div", { "data-tables": "true" }) },
  })("@/features/query/query-screen");

  let switched = false;
  const startPageSqlTab = tabsState.createSqlTab("sql-1", undefined, { fromStartPage: true });
  await act(async () => {
    root.render(
      createElement(queryScreenMod.QueryScreen, {
        tab: startPageSqlTab,
        onSwitchToBrowse: () => {
          switched = true;
        },
      }),
    );
  });

  assert.equal(document.querySelector("h1"), null);
  assert.match(document.body.textContent, /Read-only SQL across the network/);
  assert.match(document.body.textContent, /start from one of these/);
  const browseBtn = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Browse");
  assert.ok(browseBtn);
  await act(async () => browseBtn.click());
  assert.equal(switched, true);

  const prefilledTab = tabsState.createSqlTab("sql-2", "SELECT * FROM dom LIMIT 10");
  await act(async () => {
    root.render(createElement(queryScreenMod.QueryScreen, { tab: prefilledTab }));
  });
  assert.doesNotMatch(document.body.textContent, /start from one of these/);
  assert.match(document.body.textContent, /click Run to execute this query/);
});

test("Network icon uses Waypoints consistently in navigation, Menu, and TabStrip", async (t) => {
  const { Waypoints } = require("lucide-react");
  const { destinations } = loader({})("@/app/navigation");
  const networkDest = destinations.find((d) => d.command === "go-network");
  assert.equal(networkDest.icon, Waypoints);

  const ui = await mountWorkspace(t, {});
  await ui.click("Menu");
  const menuNetworkSvg = ui.menuItem("Network").querySelector("svg");
  assert.ok(menuNetworkSvg);
  await ui.clickMenuItem("Network");
  const tabNetworkSvg = ui.tabElements()[1].querySelector("svg");
  assert.ok(tabNetworkSvg);
  assert.equal(tabNetworkSvg.innerHTML, menuNetworkSvg.innerHTML);
});

test("formatSql breaks single-line clauses and long WHERE conditions while preserving quotes and BETWEEN", () => {
  const { formatSql } = loader({})("@/lib/sql");

  assert.equal(
    formatSql("SELECT url, title FROM pages WHERE site = 'acme.example'"),
    "SELECT url, title\nFROM pages\nWHERE site = 'acme.example'",
  );

  assert.equal(
    formatSql(
      "SELECT p.url, d.text FROM pages p LEFT JOIN dom d USING (capture_id) WHERE p.site = 'a' AND http_status BETWEEN 200 AND 299 AND d.text LIKE '%WHERE AND%' ORDER BY p.url LIMIT 50",
    ),
    [
      "SELECT p.url, d.text",
      "FROM pages p",
      "LEFT JOIN dom d USING (capture_id)",
      "WHERE p.site = 'a'",
      "  AND http_status BETWEEN 200 AND 299",
      "  AND d.text LIKE '%WHERE AND%'",
      "ORDER BY p.url",
      "LIMIT 50",
    ].join("\n"),
  );

  const multilineLongWhere =
    "SELECT url\nFROM captures\nWHERE site = 'books.toscrape.com' AND CAST(observed_at AS BIGINT) >= 1 AND host = 'books.toscrape.com'\nLIMIT 10";
  assert.equal(
    formatSql(multilineLongWhere),
    [
      "SELECT url",
      "FROM captures",
      "WHERE site = 'books.toscrape.com'",
      "  AND CAST(observed_at AS BIGINT) >= 1",
      "  AND host = 'books.toscrape.com'",
      "LIMIT 10",
    ].join("\n"),
  );
});

test("SQL inspector open/closed state persists across new tabs via localStorage", (t) => {
  const data = new Map();
  const prevWindow = global.window;
  global.window = {
    localStorage: {
      getItem: (key) => (data.has(key) ? data.get(key) : null),
      setItem: (key, val) => data.set(key, String(val)),
    },
  };
  t.after(() => {
    if (prevWindow === undefined) delete global.window;
    else global.window = prevWindow;
  });

  const tabsState = loader({})("@/app/tabs-state");
  assert.equal(tabsState.createSqlTab("sql-a").inspectorOpen, true);
  tabsState.saveSqlInspectorOpen(false);
  assert.equal(tabsState.createSqlTab("sql-b").inspectorOpen, false);
  tabsState.saveSqlInspectorOpen(true);
  assert.equal(tabsState.createSqlTab("sql-c").inspectorOpen, true);
});
