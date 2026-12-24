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

async function mountWorkspace(t, control = {}, { activeCrawls = 0, storage, solo = false } = {}) {
  const { window } = new JSDOM("<main></main>", storage ? { url: "http://localhost/" } : undefined);
  if (storage) {
    Object.defineProperty(window, "localStorage", { value: storage, configurable: true });
  }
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
  let contextMenu = null;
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
      showContextMenu: async (items) => {
        contextMenu = items;
      },
    },
    "@/components/ui/dropdown-menu": createDropdownMenuStub(),
    "@/features/peer/queries": {
      useStatus: () => ({
        data: {
          network: solo ? null : "atlas",
          peer: { activeCrawls, neighbours: {}, networkId: "atlas123456789", boardPeers: 1, solo },
        },
      }),
    },
    "@/features/network/queries": {
      useChoices: () => ({
        data: { selected: { ssh: null, data: null }, saved: [], generation: 5 },
      }),
      useChangeConnection: () => ({ mutate: () => {}, isPending: false }),
    },
    "@/features/network/network-switcher": {
      NetworkSwitcher: () =>
        createElement("button", { type: "button", "data-testid": "network-switcher" }, "This computer"),
    },
    "@tanstack/react-router": {
      Link: ({ to, children, ...rest }) => createElement("a", { href: to, ...rest }, children),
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
  const session = modules["@/app/session"];
  session.newCrawlSheet.set(null);

  let api = null;

  function Harness() {
    const ctx = useResearch();
    api = ctx;
    return createElement(
      "div",
      null,
      createElement(ResearchHeader),
      createElement(
        "div",
        null,
        createElement(ResearchSidebar),
        ctx.researches.map((item) => {
          const researchActive = ctx.operationalView === null && item.id === ctx.activeResearchId;
          return createElement(
            "div",
            { key: item.id, hidden: !researchActive },
            createElement(BrowseScreen, {
              researchId: item.id,
              browse: item.browse,
              active: researchActive && item.view === "browse",
            }),
            createElement(
              "section",
              { hidden: !(researchActive && item.view === "sql"), "data-sql-view": item.id },
              createElement(
                "button",
                { type: "button", onClick: () => ctx.runSql(item.id) },
                `Run ${item.id}`,
              ),
              createElement("textarea", {
                "aria-label": `SQL editor ${item.id}`,
                value: item.sql.sql,
                onChange: (event) => ctx.setSqlText(item.id, event.target.value),
              }),
              createElement("pre", { "data-sql-preview": item.id }, item.sql.sql),
              createElement("span", { "data-sql-history": item.id }, String(item.sql.history.length)),
            ),
            createElement(
              "section",
              { hidden: !(researchActive && item.view === "agent"), "data-agent-view": item.id },
              `Agent:${item.id}`,
            ),
          );
        }),
        ctx.operationalView !== null
          ? createElement("section", { "data-operational-view": ctx.operationalView }, `Operational:${ctx.operationalView}`)
          : null,
      ),
      createElement(StatusBar),
      createElement(MenuCommands, { scope }),
    );
  }

  let onboardingOpened = 0;
  let setSuspendedExternal = null;

  function Root() {
    const [suspended, setSuspended] = useState(false);
    setSuspendedExternal = setSuspended;
    return createElement(
      QueryClientProvider,
      { client },
      createElement(
        ResearchProvider,
        {
          scope,
          solo,
          suspended,
          onOpenSoloOnboarding: () => {
            onboardingOpened += 1;
            setSuspended(true);
          },
        },
        createElement(Harness),
      ),
    );
  }

  await act(async () => {
    root.render(createElement(Root));
  });

  const flush = async () => {
    for (let i = 0; i < 4; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
  };
  const visible = (el) => !el.closest("[hidden]");
  const button = (label) => {
    const match = [...document.querySelectorAll("button")]
      .filter(visible)
      .find((b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label);
    assert.ok(match, `Missing button ${label}`);
    return match;
  };
  const click = async (label) => {
    await act(async () => button(label).click());
    await flush();
  };
  const keydown = (init) =>
    act(async () => {
      window.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    });
  const submitBrowse = async (value) => {
    const input = [...document.querySelectorAll('input[aria-label="Address or query"]')].find(visible);
    assert.ok(input, "Missing visible Browse input");
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, value);
      input.dispatchEvent(new window.Event("input", { bubbles: true }));
    });
    const form = input.closest("form");
    await act(async () => {
      form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
    });
    await flush();
  };

  return {
    window,
    scope,
    session,
    api: () => api,
    contextMenu: () => contextMenu,
    button,
    click,
    keydown,
    submitBrowse,
    menu: (id) => act(async () => menuListener(id)),
    visible,
    onboardingOpened: () => onboardingOpened,
    setSuspended: (next) => act(async () => setSuspendedExternal(next)),
  };
}

test("research-state reducer preserves SQL history, backs Browse to Start Page, isolates operational screens, and keeps last-research invariant", () => {
  const rs = loader({})("@/app/research-state");
  let state = rs.createInitialResearchState("r-1");
  assert.equal(state.researches.length, 1);
  assert.equal(rs.researchTitle(rs.activeResearch(state)), "New research");
  assert.equal(rs.isBlankBrowse(rs.activeResearch(state).browse), true);
  assert.equal(rs.canBrowseBack(rs.activeResearch(state).browse), false);

  state = rs.researchReducer(state, { type: "browse-start-submit", id: "r-1", input: "pricing" });
  state = rs.researchReducer(state, {
    type: "browse-resolve",
    id: "r-1",
    view: {
      kind: "results",
      input: "pricing",
      reply: {
        mode: "search",
        targetUrl: null,
        results: [],
        coverage: "1/1",
        indexingUncertain: false,
        answered: 1,
        expected: 1,
        missing: [],
        capturesReady: 0,
        capturesArchived: 0,
        elapsedMs: 1,
      },
    },
  });
  assert.equal(rs.researchTitle(rs.activeResearch(state)), "pricing");
  assert.equal(rs.canBrowseBack(rs.activeResearch(state).browse), true);

  state = rs.researchReducer(state, { type: "browse-go-back", id: "r-1" });
  assert.equal(rs.isBlankBrowse(rs.activeResearch(state).browse), true);
  assert.equal(rs.canBrowseForward(rs.activeResearch(state).browse), true);

  state = rs.researchReducer(state, { type: "sql-set-text", id: "r-1", sql: "SELECT url FROM pages LIMIT 5" });
  state = rs.researchReducer(state, { type: "open-sql-in-research", id: "r-1", sql: "SELECT site FROM hosts" });
  assert.equal(rs.activeResearch(state).view, "sql");
  assert.equal(rs.activeResearch(state).sql.history.length, 1);
  assert.match(rs.activeResearch(state).sql.history[0], /SELECT url FROM pages LIMIT 5/);

  state = rs.researchReducer(state, {
    type: "restore-sql-history",
    id: "r-1",
    sql: rs.activeResearch(state).sql.history[0],
  });
  assert.equal(rs.activeResearch(state).sql.sql, "SELECT url FROM pages LIMIT 5");
  assert.match(rs.activeResearch(state).sql.history[0], /SELECT site/);

  state = rs.researchReducer(state, { type: "open-operational", view: "network" });
  assert.equal(state.operationalView, "network");
  assert.equal(state.researches.length, 1);
  state = rs.researchReducer(state, { type: "close-operational" });
  assert.equal(state.operationalView, null);
  assert.equal(rs.activeResearch(state).view, "sql");

  state = rs.researchReducer(state, { type: "close-research", id: "r-1", replacementId: "r-2" });
  assert.equal(state.researches.length, 1);
  assert.equal(state.activeResearchId, "r-2");
  assert.equal(rs.researchTitle(rs.activeResearch(state)), "New research");
});

test("auto-hiding sidebar reveals on left-edge hover, pins via localStorage, and returns from operational views without spawning researches", async (t) => {
  const store = new Map();
  const storage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
    removeItem: (key) => store.delete(key),
  };

  const ui = await mountWorkspace(t, {}, { activeCrawls: 2, storage });

  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') === null);
  const edge = document.querySelector('[data-sidebar-edge="true"]');
  assert.ok(edge !== null);

  await act(async () => {
    edge.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true }));
  });
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') !== null);

  await ui.click("Pin sidebar");
  assert.equal(store.get("owc:sidebar:pinned"), "true");
  assert.ok(document.querySelector('[data-sidebar-edge="true"]') === null);
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') !== null);

  await ui.click("Auto-hide sidebar");
  assert.equal(store.get("owc:sidebar:pinned"), "false");
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') === null);

  await ui.keydown({ key: "\\", ctrlKey: true });
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') !== null);

  const networkBtn = [...document.querySelectorAll('nav[aria-label="Peer and network"] button')].find((b) =>
    b.textContent.includes("Network"),
  );
  assert.ok(networkBtn !== undefined);
  await act(async () => networkBtn.click());

  assert.equal(ui.api().operationalView, "network");
  assert.equal(ui.api().researches.length, 1);
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') === null);
  assert.ok(ui.button("Back to New research"));

  await ui.keydown({ key: "Tab", ctrlKey: true });
  assert.equal(ui.api().operationalView, null);
  assert.equal(ui.api().researches.length, 1);

  await ui.menu("go-crawls");
  assert.equal(ui.api().operationalView, "crawls");
  await ui.menu("close-research");
  assert.equal(ui.api().operationalView, null);
  assert.equal(ui.api().researches.length, 1);

  await ui.keydown({ key: "\\", ctrlKey: true });
  const backdrop = document.querySelector('[data-sidebar-backdrop="true"]');
  assert.ok(backdrop !== null);
  await act(async () => backdrop.click());
  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') === null);
});

test("the SQL view stops editing a saved view when other SQL is opened or restored, but not when a fix is applied", () => {
  const rs = loader({})("@/app/research-state");
  const reduce = (state, action) => rs.researchReducer(state, { id: "r1", ...action });
  const first = rs.createResearch("r1");
  const start = { researches: [first], activeResearchId: "r1", operationalView: null };
  const view = (state) => rs.activeResearch(state).sql.view;
  const sql = "select   site from pages";
  const editing = reduce(start, { type: "open-sql-in-research", sql, view: "prices" });

  assert.equal(view(editing), "prices");
  assert.equal(rs.activeResearch(editing).sql.sql, sql);
  assert.equal(view(reduce(editing, { type: "sql-set-text", sql: "SELECT 1" })), "prices");
  assert.equal(view(reduce(editing, { type: "restore-sql-history", sql: "SELECT 2", view: "prices" })), "prices");
  assert.equal(view(reduce(editing, { type: "restore-sql-history", sql: "SELECT 2" })), undefined);
  assert.equal(view(reduce(editing, { type: "open-sql-in-research", sql: "SELECT 3" })), undefined);
});

test("right-clicking a research renames it, an empty name brings back the automatic one, and Escape changes nothing", async (t) => {
  const ui = await mountWorkspace(t);
  await ui.keydown({ key: "\\", ctrlKey: true });
  const item = () => document.querySelector('[role="listitem"]');
  const field = () => document.querySelector('input[aria-label="Research name"]');
  const rename = async () => {
    await act(async () => item().dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    assert.deepEqual(ui.contextMenu().map(({ label }) => label), ["Rename", "Close"]);
    await act(async () => ui.contextMenu()[0].action());
  };
  const type = (value) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(field(), value);
    field().dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  const press = (key) => act(async () => field().dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true })));

  await rename();
  assert.equal(field().value, "New research");
  const overlay = document.querySelector('[data-sidebar-overlay="true"]');
  await act(async () => {
    overlay.dispatchEvent(new window.MouseEvent("mouseout", { bubbles: true, relatedTarget: document.body }));
    await new Promise((resolve) => setTimeout(resolve, 260));
  });
  assert.ok(field());
  await type("  Terms   of service ");
  await press("Enter");
  assert.equal(field(), null);
  assert.match(item().textContent, /^Terms of service/);

  await rename();
  await type("Something else");
  await press("Escape");
  assert.match(item().textContent, /^Terms of service/);

  await rename();
  await type("");
  await press("Enter");
  assert.match(item().textContent, /^New research/);
});

test("Open in SQL from Browse Rows switches to SQL inside the same Research without clobbering prior SQL", async (t) => {
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "",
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
      elapsedMs: 3,
    }),
    sql: async (sql) => {
      if (sql.includes("JOIN documents")) {
        return {
          columns: ["text", "parse_error"],
          rows: [["<h1>Acme Pricing</h1>", null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.toLowerCase().includes("count(*)")) {
        return {
          columns: ["total"],
          rows: [[sql.includes("JOIN json") ? 0 : 1]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("JOIN dom")) {
        return {
          columns: ["node_index", "depth", "kind", "name", "attributes", "text"],
          rows: [[0, 1, "element", "h1", "{}", "Acme Pricing"]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
          elapsedMs: 2,
        };
      }
      if (sql.includes("FROM captures")) {
        return {
          columns: [
            "id",
            "observed_at",
            "http_status",
            "flagged",
            "flags",
            "redirect_url",
            "media_type",
            "format",
            "response_time",
            "byte_length",
            "has_body",
            "content_sha256",
            "requested_url",
            "peer",
            "fleet_id",
            "previous_hash",
          ],
          rows: [
            [
              "cap-1",
              "2026-12-20T10:00:00Z",
              200,
              false,
              "",
              null,
              "text/html",
              "html",
              42,
              1200,
              true,
              "abc",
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
      return {
        columns: ["site"],
        rows: [["acme.example"]],
        coverage: "1/1 indexers answered",
        indexingUncertain: false,
        elapsedMs: 2,
      };
    },
  });

  await act(async () => {
    ui.api().setSqlText(ui.api().activeResearchId, "SELECT site FROM pages LIMIT 3");
  });
  await ui.submitBrowse(hit.url);
  await ui.click("Rows");
  await ui.click("Open in SQL");

  assert.equal(ui.api().researches.length, 1);
  assert.equal(ui.api().active.view, "sql");
  assert.match(ui.api().active.sql.sql, /JOIN dom/);
  assert.equal(ui.api().active.sql.history.length, 1);
  assert.equal(ui.api().active.sql.history[0], "SELECT site FROM pages LIMIT 3");

  await ui.click("Browse");
  const openSqlBtn = ui.button("Open in SQL");
  await act(async () => {
    openSqlBtn.dispatchEvent(new window.MouseEvent("click", { bubbles: true, ctrlKey: true }));
  });
  assert.equal(ui.api().researches.length, 2);
  assert.equal(ui.api().active.view, "sql");
});

test("Browse Back to Start Page keeps Forward visible and restores the page when clicked", async (t) => {
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "",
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
      elapsedMs: 3,
    }),
  });

  await ui.submitBrowse(hit.url);
  assert.equal(ui.api().active.browse.view.kind, "page");
  await ui.click("Back");
  assert.equal(ui.api().active.browse.view.kind, "landing");

  const forwardBtn = ui.button("Forward");
  assert.equal(forwardBtn.disabled, false);
  await ui.click("Forward");
  assert.equal(ui.api().active.browse.view.kind, "page");
  assert.equal(ui.api().active.browse.view.hit.url, hit.url);
});

test("reopening identical running SQL clears running state, sidebar buttons are keyboard-focusable, and stored pin loads open", async (t) => {
  const store = new Map([["owc:sidebar:pinned", "true"]]);
  const storage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
    removeItem: (key) => store.delete(key),
  };
  let resolveSlowSql = null;
  const ui = await mountWorkspace(
    t,
    {
      sql: () =>
        new Promise((resolve) => {
          resolveSlowSql = resolve;
        }),
    },
    { storage },
  );

  assert.ok(document.querySelector('aside[aria-label="Researches and navigation"]') !== null);
  const firstId = ui.api().activeResearchId;
  const firstBtn = document.getElementById(`research-item-${firstId}`);
  assert.ok(firstBtn !== null);
  assert.equal(firstBtn.tagName, "BUTTON");

  await act(async () => {
    ui.api().openSql("SELECT url FROM pages LIMIT 5", { run: true });
  });
  assert.equal(ui.api().active.sql.run.status, "running");

  await act(async () => {
    ui.api().openSql("SELECT url FROM pages LIMIT 5");
  });
  assert.equal(ui.api().active.sql.run.status, "idle");
  assert.ok(resolveSlowSql !== null);
});

test("keyboard shortcuts create, switch, and close Researches cleanly including last-research reset", async (t) => {
  const ui = await mountWorkspace(t);

  await ui.keydown({ key: "t", ctrlKey: true });
  assert.equal(ui.api().researches.length, 2);
  const secondId = ui.api().activeResearchId;

  await ui.keydown({ key: "Tab", ctrlKey: true });
  assert.notEqual(ui.api().activeResearchId, secondId);

  await ui.keydown({ key: "w", ctrlKey: true });
  assert.equal(ui.api().researches.length, 1);
  assert.equal(ui.api().activeResearchId, secondId);

  await ui.keydown({ key: "w", ctrlKey: true });
  assert.equal(ui.api().researches.length, 1);
  assert.notEqual(ui.api().activeResearchId, secondId);
});

test("Network icon uses Waypoints consistently in navigation and ResearchSidebar", async (t) => {
  const ui = await mountWorkspace(t);
  await ui.keydown({ key: "\\", ctrlKey: true });
  const nav = document.querySelector('nav[aria-label="Peer and network"]');
  assert.ok(nav !== null);
  const netBtn = [...nav.querySelectorAll("button")].find((b) => b.textContent.includes("Network"));
  assert.ok(netBtn !== undefined);
  const svg = netBtn.querySelector("svg");
  assert.ok(svg !== null);
  assert.ok(svg.classList.contains("lucide-waypoints") || svg.querySelectorAll("circle").length >= 4);
});

test("formatSql breaks single-line clauses and long WHERE conditions while preserving quotes and BETWEEN", () => {
  const { formatSql } = loader({})("@/lib/sql");
  assert.equal(
    formatSql("SELECT site, count(*) FROM pages WHERE site = 'a.test' AND status = 200 GROUP BY site ORDER BY 2 DESC LIMIT 10"),
    "SELECT site, count(*)\nFROM pages\nWHERE site = 'a.test'\n  AND status = 200\nGROUP BY site\nORDER BY 2 DESC\nLIMIT 10",
  );
  assert.equal(
    formatSql("SELECT * FROM captures WHERE status BETWEEN 200 AND 299"),
    "SELECT *\nFROM captures\nWHERE status BETWEEN 200 AND 299",
  );
});

test("solo mode gates Network and My fleet behind onboarding and suspends workspace shortcuts while open", async (t) => {
  const ui = await mountWorkspace(t, {}, { solo: true });
  await ui.keydown({ key: "t", ctrlKey: true });
  assert.equal(ui.api().researches.length, 2);

  await ui.keydown({ key: "\\", ctrlKey: true });
  const nav = document.querySelector('nav[aria-label="Peer and network"]');
  assert.ok(nav !== null);
  const netBtn = [...nav.querySelectorAll("button")].find((b) => b.textContent.includes("Network"));
  assert.ok(netBtn !== undefined);
  await act(async () => netBtn.click());
  assert.equal(ui.onboardingOpened(), 1);
  assert.equal(ui.api().operationalView, null);
  assert.equal(ui.api().researches.length, 2);

  await ui.keydown({ key: "w", ctrlKey: true });
  assert.equal(ui.api().researches.length, 2);

  await ui.setSuspended(false);
  await ui.keydown({ key: "w", ctrlKey: true });
  assert.equal(ui.api().researches.length, 1);
});
