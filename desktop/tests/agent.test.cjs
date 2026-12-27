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
    DropdownMenuItem: ({ children, onSelect, disabled, "aria-current": current }) => {
      const { setOpen } = useContext(MenuContext);
      return createElement(
        "button",
        {
          type: "button",
          role: "menuitem",
          disabled: Boolean(disabled),
          "aria-current": current,
          onClick: () => {
            if (disabled) return;
            let keepOpen = false;
            onSelect?.({ preventDefault: () => (keepOpen = true) });
            if (!keepOpen) setOpen(false);
          },
        },
        children,
      );
    },
    DropdownMenuSeparator: () => createElement("hr"),
    DropdownMenuShortcut: ({ children }) => createElement("span", null, children),
  };
}

function createMockAgentBridge(initialHarnesses) {
  let harnesses = initialHarnesses ?? [
    {
      id: "claude",
      displayName: "Claude Code",
      available: true,
      isClaude: true,
      detail: "Ready",
    },
  ];
  let sessionSeq = 0;
  const listeners = new Set();
  const calls = {
    harnesses: 0,
    harnessRefresh: [],
    models: [],
    startSession: [],
    startSqlFix: [],
    startViewProposal: [],
    sendSqlFix: [],
    prompt: [],
    choices: [],
    respondPermission: [],
    cancelTurn: [],
    closeSession: [],
  };

  let nextPromptError = null;
  const models = {};
  const bridge = {
    harnesses: async (refresh) => {
      calls.harnesses += 1;
      calls.harnessRefresh.push(Boolean(refresh));
      if (harnesses instanceof Error) throw harnesses;
      return harnesses;
    },
    models: async (harness) => {
      calls.models.push(harness);
      const listed = models[harness];
      if (listed instanceof Error) throw listed;
      return listed ?? [];
    },
    startSession: async (args) => {
      sessionSeq += 1;
      const sessionId = `agent-${sessionSeq}`;
      calls.startSession.push({ ...args, sessionId });
      return sessionId;
    },
    startSqlFix: async (args) => {
      sessionSeq += 1;
      const sessionId = `agent-${sessionSeq}`;
      calls.startSqlFix.push({ ...args, sessionId });
      return sessionId;
    },
    startViewProposal: async (args) => {
      sessionSeq += 1;
      const sessionId = `agent-${sessionSeq}`;
      calls.startViewProposal.push({ ...args, sessionId });
      return sessionId;
    },
    sendSqlFix: async (sessionId, request) => {
      calls.sendSqlFix.push({ sessionId, ...request });
    },
    prompt: async (sessionId, prompt, contexts, choice) => {
      calls.prompt.push({ sessionId, prompt, contexts: contexts ? [...contexts] : [] });
      calls.choices.push(choice);
      if (nextPromptError) {
        const err = nextPromptError;
        nextPromptError = null;
        throw err;
      }
    },
    respondPermission: async (sessionId, requestId, allow) => {
      calls.respondPermission.push({ sessionId, requestId, allow });
    },
    cancelTurn: async (sessionId) => {
      calls.cancelTurn.push(sessionId);
    },
    closeSession: async (sessionId) => {
      calls.closeSession.push(sessionId);
    },
    listen: async (handler) => {
      listeners.add(handler);
      return () => {
        listeners.delete(handler);
      };
    },
  };

  return {
    bridge,
    calls,
    models,
    setHarnesses(next) {
      harnesses = next;
    },
    failNextPrompt(message) {
      nextPromptError = new Error(message);
    },
    emit(envelope) {
      for (const handler of listeners) {
        handler(envelope);
      }
    },
  };
}

function loadAgentWorkspaceModules(imports = {}) {
  const map = { ...imports };
  const load = loader(map);
  const resizable = load("@/components/layout/resizable");
  map["./column-widths"] = load("@/components/column-widths");
  map["./resizable"] = resizable;
  map["./layout/resizable"] = resizable;
  map["@/components/layout/resizable"] = resizable;
  map["@/components/data-table"] = load("@/components/data-table");
  map["@/components/world-map"] = load("@/components/world-map");
  const loadingProgress = load("@/components/loading-progress");
  map["./loading-progress"] = loadingProgress;
  map["@/components/loading-progress"] = loadingProgress;
  const crawlWatch = load("@/features/agent/crawl-watch");
  map["./crawl-watch"] = crawlWatch;
  map["@/features/agent/crawl-watch"] = crawlWatch;
  const visualSpec = load("@/features/agent/visual-spec");
  map["./visual-spec"] = visualSpec;
  map["@/features/agent/visual-spec"] = visualSpec;
  const visualCard = load("@/features/agent/visual-card");
  map["./visual-card"] = visualCard;
  map["@/features/agent/visual-card"] = visualCard;
  const agentBridgeMod = load("@/features/agent/bridge");
  map["./bridge"] = agentBridgeMod;
  map["@/features/agent/bridge"] = agentBridgeMod;
  const agentState = load("@/features/agent/state");
  map["./state"] = agentState;
  map["@/features/agent/state"] = agentState;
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
  const crawlRequest = load("@/features/agent/crawl-request");
  map["./crawl-request"] = crawlRequest;
  map["@/features/agent/crawl-request"] = crawlRequest;
  const outputsIsland = load("@/features/agent/outputs-island");
  map["./outputs-island"] = outputsIsland;
  map["@/features/agent/outputs-island"] = outputsIsland;
  const harnessPicker = load("@/features/agent/harness-picker");
  map["./harness-picker"] = harnessPicker;
  map["@/features/agent/harness-picker"] = harnessPicker;
  const crawlCard = load("@/features/agent/crawl-card");
  map["./crawl-card"] = crawlCard;
  map["@/features/agent/crawl-card"] = crawlCard;
  const viewApprovalCard = load("@/features/agent/view-approval-card");
  map["./view-approval-card"] = viewApprovalCard;
  map["@/features/agent/view-approval-card"] = viewApprovalCard;
  const markdown = load("@/features/agent/markdown");
  map["./markdown"] = markdown;
  map["@/features/agent/markdown"] = markdown;
  const workLog = load("@/features/agent/work-log");
  map["./work-log"] = workLog;
  map["@/features/agent/work-log"] = workLog;
  const timelineFollow = load("@/features/agent/use-timeline-follow");
  map["./use-timeline-follow"] = timelineFollow;
  map["@/features/agent/use-timeline-follow"] = timelineFollow;
  const agentScreen = load("@/features/agent/agent-screen");
  map["./agent-screen"] = agentScreen;
  map["@/features/agent/agent-screen"] = agentScreen;
  for (const name of [
    "history",
    "fetch-now",
    "sql",
    "html-reader",
    "selection",
    "surroundings",
    "panel",
    "use-highlight",
    "timeline",
    "content-view",
    "highlight-menu",
    "view-tray",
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
  const menuCommands = load("@/app/menu-commands");
  map["./menu-commands"] = menuCommands;
  map["@/app/menu-commands"] = menuCommands;
  const { createStore } = load("@/lib/store");
  map["./queries"] = map["@/features/query/queries"] ?? { useTables: () => ({ data: [] }) };
  map["./query-progress"] = { QueryProgress: () => null };
  map["./results-table"] = map["@/features/query/results-table"] ?? { ResultsTable: () => null };
  map["./run"] = {
    queryRun: createStore({ status: "idle", id: 0 }),
    runQuery: () => {},
    cancelQuery: () => {},
    clearQuery: () => {},
  };
  map["./sql-editor"] = map["@/features/query/sql-editor"] ?? { SqlEditor: () => null };
  map["./sql-templates"] = load("@/features/query/sql-templates");
  map["./table-browser"] = map["@/features/query/table-browser"] ?? { TableBrowser: () => null };
  const queryScreen = load("@/features/query/query-screen");
  map["@/features/query/query-screen"] = queryScreen;
  return map;
}

async function flush() {
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

async function mountAgentWorkspace(
  t,
  { controlImpl = {}, mockAgent = createMockAgentBridge(), crawlWatchOptions, storage } = {},
) {
  const { window } = new JSDOM("<main></main>", storage ? { url: "http://localhost/" } : undefined);
  if (storage) {
    Object.defineProperty(window, "localStorage", { value: storage, configurable: true });
  }
  global.window = window;
  global.document = window.document;
  global.HTMLElement = window.HTMLElement;
  global.HTMLTextAreaElement = window.HTMLTextAreaElement;
  global.HTMLInputElement = window.HTMLInputElement;
  global.Element = window.Element;
  global.Node = window.Node;
  global.Event = window.Event;
  global.KeyboardEvent = window.KeyboardEvent;
  global.MouseEvent = window.MouseEvent;
  global.MutationObserver = window.MutationObserver;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  Object.defineProperty(global, "navigator", { value: { userAgent: "Linux" }, configurable: true });
  window.HTMLElement.prototype.scrollIntoView = function () {
    global.__lastScrolledId = this.id || null;
  };
  global.__lastScrolledId = null;

  let menuListener = null;
  const copiedTexts = [];
  const scope = { generation: 1, networkId: "net-1" };

  const modules = loadAgentWorkspaceModules({
    "@/lib/control": { control: { listViews: async () => [], ...controlImpl } },
    "@/lib/native": {
      isMac: false,
      shortcut: (key) => (key === "↩" ? "Ctrl+Enter" : `Ctrl+${key}`),
      useMenuEvents: (handler) => {
        menuListener = handler;
      },
      copyText: (text) => {
        copiedTexts.push(text);
      },
      exportCsv: () => Promise.resolve(false),
    },
    "@/components/ui/dropdown-menu": createDropdownMenuStub(),
    "@/features/peer/queries": {
      useStatus: () => ({ data: { generation: 1, peer: { networkId: "net-1", activeCrawls: 0 } } }),
    },
    "@/features/query/queries": {
      useTables: () => ({ data: [] }),
    },
    "@/features/query/sql-editor": {
      SqlEditor: ({ ref, value, onChange, children }) =>
        createElement(
          "div",
          null,
          createElement("textarea", {
            "aria-label": "SQL editor",
            ref,
            value,
            onChange: (event) => onChange(event.target.value),
          }),
          children,
        ),
    },
    "@/features/query/results-table": {
      ResultsTable: ({ result }) =>
        createElement("div", { "data-testid": "sql-results" }, `${result.rows.length} rows · ${result.coverage}`),
    },
    "@/features/query/table-browser": {
      TableBrowser: () => createElement("div", null, "Tables"),
    },
    "@/components/layout/screen": {
      Inspector: ({ open, children }) => (open ? createElement("aside", null, children) : null),
    },
    "@tanstack/react-router": {
      Link: ({ children }) => createElement("a", null, children),
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
  });

  modules["@/features/agent/bridge"].setAgentBridgeOverride(mockAgent.bridge);

  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient();
  const root = createRoot(document.querySelector("main"));

  const { ResearchProvider, useResearch } = modules["@/app/research"];
  const { ResearchHeader } = modules["@/app/research-header"];
  const { ResearchSidebar } = modules["@/app/research-sidebar"];
  const { MenuCommands } = modules["@/app/menu-commands"];
  const { BrowseScreen } = modules["@/features/browse/browse-screen"];
  const { QueryScreen } = modules["@/features/query/query-screen"];
  const { AgentScreen } = modules["@/features/agent/agent-screen"];

  let researchHandle = null;

  function TestApp({ activeScope }) {
    return createElement(
      QueryClientProvider,
      { client },
      createElement(
        ResearchProvider,
        { scope: activeScope, crawlWatchOptions },
        createElement(InnerShell, { activeScope }),
      ),
    );
  }

  function InnerShell({ activeScope }) {
    const ctx = useResearch();
    researchHandle = ctx;
    return createElement(
      "div",
      null,
      createElement(ResearchHeader),
      createElement(ResearchSidebar),
      createElement(MenuCommands, { scope: activeScope }),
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
            "div",
            { hidden: !(researchActive && item.view === "sql") },
            createElement(QueryScreen, {
              researchId: item.id,
              sqlState: item.sql,
            }),
          ),
          createElement(AgentScreen, {
            researchId: item.id,
            tab: item.agent,
            active: researchActive && item.view === "agent",
          }),
        );
      }),
      ctx.operationalView !== null
        ? createElement("div", { "data-operational": ctx.operationalView }, `Utility: ${ctx.operationalView}`)
        : null,
    );
  }

  await act(async () => {
    root.render(createElement(TestApp, { activeScope: scope }));
  });
  await flush();

  t.after(async () => {
    await act(async () => root.unmount());
    modules["@/features/agent/bridge"].setAgentBridgeOverride(null);
    modules["@/features/agent/use-timeline-follow"].clearTimelineScrollMemory();
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.HTMLElement;
    delete global.HTMLTextAreaElement;
    delete global.HTMLInputElement;
    delete global.Element;
    delete global.Node;
    delete global.Event;
    delete global.KeyboardEvent;
    delete global.MouseEvent;
    delete global.MutationObserver;
    delete global.IS_REACT_ACT_ENVIRONMENT;
    delete global.__lastScrolledId;
  });

  function visibleButtons() {
    return [...document.querySelectorAll("button")].filter((btn) => !btn.closest("[hidden]"));
  }

  function findButton(label) {
    return (
      visibleButtons().find((btn) => btn.getAttribute("aria-label") === label) ??
      visibleButtons().find((btn) => btn.textContent.trim() === label) ??
      visibleButtons().find((btn) => btn.textContent.includes(label)) ??
      null
    );
  }

  function setInputValue(el, value) {
    const proto = el.tagName === "TEXTAREA" ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, "value").set;
    setter.call(el, value);
    el.dispatchEvent(new window.Event("input", { bubbles: true }));
    el.dispatchEvent(new window.Event("change", { bubbles: true }));
  }

  return {
    scope,
    queryClient: client,
    mockAgent,
    modules,
    copiedTexts,
    getResearch: () => researchHandle,
    rerenderScope: async (nextScope) => {
      await act(async () => {
        root.render(createElement(TestApp, { activeScope: nextScope }));
      });
      await flush();
    },
    menu: async (command) => {
      await act(async () => {
        menuListener?.(command);
      });
      await flush();
    },
    tabElements: () => [...document.querySelectorAll('[role="tab"]')],
    visibleButtons,
    findButton,
    setInputValue,
    click: async (label) => {
      const btn = findButton(label);
      assert.ok(btn !== null, `Button not found: ${label}`);
      await act(async () => {
        btn.click();
      });
      await flush();
    },
    text: () => document.body.textContent ?? "",
  };
}

test("agent state reducer handles titles, context formatting, streaming, SQL numbering, visuals, approvals and outputs", () => {
  const agentState = loader({ "@/lib/control": { control: {} } })("@/features/agent/state");
  const {
    createAgentTab,
    isBlankAgentStartPage,
    buildBrowseContextChip,
    buildRowContextChip,
    buildSqlContextChip,
    buildViewContextChip,
    toPromptContexts,
    startAgentTurn,
    applyAgentEvent,
    updateAgentPermissionState,
    collectOutputs,
  } = agentState;

  const blank = createAgentTab("tab-a", { fromStartPage: true });
  assert.equal(isBlankAgentStartPage(blank), true);

  const pageChip = buildBrowseContextChip({
    url: "https://books.example/catalogue/book-1",
    site: "books.example",
    title: "A Light in the Attic",
    captureId: "cap-9",
    observedAt: "2026-12-20T12:00:00Z",
  });
  const rowChip = buildRowContextChip({
    url: "https://books.example/catalogue/book-1",
    site: "books.example",
    title: "A Light in the Attic",
    captureId: "cap-9",
    observedAt: "2026-12-20T12:00:00Z",
    table: "dom",
    columns: ["node_index", "name", "text"],
    values: [7, "p", "£51.77"],
  });
  const sqlChip = buildSqlContextChip({
    sql: "SELECT site, COUNT(*) FROM pages GROUP BY site",
    summary: "2 rows · 1/1 indexers answered",
  });

  const viewChip = buildViewContextChip({
    name: "views.ok_pages",
    sql: "SELECT url FROM pages WHERE status = 200",
    description: "Latest HTTP 200 pages",
  });

  const handoff = createAgentTab("tab-b", { contexts: [pageChip] });
  assert.equal(isBlankAgentStartPage(handoff), false);

  const structured = toPromptContexts([pageChip, rowChip, sqlChip, viewChip]);
  assert.equal(structured.length, 4);
  assert.equal(structured[0].kind, "browse");
  assert.equal(structured[0].url, "https://books.example/catalogue/book-1");
  assert.equal(structured[0].captureId, "cap-9");
  assert.equal(structured[1].kind, "browse");
  assert.equal(structured[1].row.table, "dom");
  assert.deepEqual(structured[1].row.fields, { node_index: "7", name: "p", text: "£51.77" });
  assert.equal(structured[2].kind, "sql");
  assert.equal(structured[2].summary, "2 rows · 1/1 indexers answered");
  assert.equal(structured[3].kind, "view");
  assert.equal(structured[3].name, "ok_pages");
  assert.equal(structured[3].description, "Latest HTTP 200 pages");

  let tab = startAgentTurn(
    handoff,
    "Summarise books.example prices across all captured catalogues without premature truncation",
    [pageChip],
    true,
  );
  assert.equal(tab.sessionStatus, "starting");

  tab = applyAgentEvent(tab, { type: "ready", displayName: "Claude Code" });
  assert.equal(tab.harnessDisplayName, "Claude Code");

  tab = applyAgentEvent(tab, { type: "textDelta", text: "Checking " });
  tab = applyAgentEvent(tab, { type: "textDelta", text: "saved pages." });
  assert.equal(tab.items.filter((item) => item.kind === "assistant").length, 1);
  assert.equal(tab.items[1].text, "Checking saved pages.");

  tab = applyAgentEvent(tab, {
    type: "toolCall",
    id: "tc-sql-1",
    name: "mcp__owc__sql",
    rawInput: { query: "SELECT site, COUNT(*) AS n FROM pages GROUP BY site" },
  });
  tab = applyAgentEvent(tab, {
    type: "toolCallUpdate",
    id: "tc-sql-1",
    name: "mcp__owc__sql",
    status: "completed",
    outputText: JSON.stringify({
      total_rows: 3,
      returned_rows: 3,
      elapsed_ms: 14,
      coverage: {
        kind: "collection",
        summary: "1 of 2 expected replies answered.",
        answered: 1,
        expected: 2,
        missing_sites: ["other.example"],
        ready_captures: 3,
        archived_captures: 4,
        awaiting_indexing: 1,
      },
    }),
  });
  const sqlItem = tab.items.find((item) => item.kind === "sql");
  assert.ok(sqlItem !== undefined);
  assert.equal(sqlItem.sqlNumber, 1);
  assert.equal(sqlItem.totalRows, 3);
  assert.equal(sqlItem.indexingUncertain, true);

  tab = applyAgentEvent(tab, {
    type: "toolCall",
    id: "tc-vis-1",
    name: "mcp__owc__visualize",
    rawInput: { title: "Pages by site" },
  });
  tab = applyAgentEvent(tab, {
    type: "toolCallUpdate",
    id: "tc-vis-1",
    name: "mcp__owc__visualize",
    status: "completed",
    outputText: JSON.stringify({
      title: "Pages by site",
      kind: "table",
      sql: "SELECT site, COUNT(*) AS n FROM pages GROUP BY site",
      spec: {},
      columns: ["site", "n"],
      total_rows: 3,
      sample_rows: [["books.example", 3]],
      elapsed_ms: 12,
    }),
  });
  const visualItem = tab.items.find((item) => item.kind === "visual");
  assert.ok(visualItem !== undefined);
  assert.equal(visualItem.id, "agent-visual-tab-b-1");
  assert.equal(visualItem.sqlNumber, 1);

  tab = applyAgentEvent(tab, {
    type: "permissionRequest",
    requestId: "perm-1",
    toolName: "mcp__owc__crawl",
    rawInput: { crawls: [{ pattern: "books.example/*", from: "https://books.example/", limit: 25 }] },
  });
  tab = updateAgentPermissionState(tab, "perm-1", "approved");
  tab = applyAgentEvent(tab, {
    type: "toolCallUpdate",
    id: "tc-crawl-1",
    name: "mcp__owc__crawl",
    status: "completed",
    outputText: JSON.stringify({
      crawls: [{ state: "accepted", crawl: "books.example/c1", message: "Crawl accepted." }],
    }),
  });
  const crawlItem = tab.items.find((item) => item.kind === "crawl-status");
  assert.ok(crawlItem !== undefined);
  assert.equal(crawlItem.crawlKey, "books.example/c1");

  tab = applyAgentEvent(tab, { type: "turnDone", stopReason: "end_turn" });
  assert.equal(tab.sessionStatus, "ready");

  const outputs = collectOutputs(tab.items);
  assert.equal(outputs.visuals.length, 1);
  assert.equal(outputs.sqls.length, 1);
  assert.equal(outputs.visuals[0].title, "Pages by site");
  assert.equal(outputs.sqls[0].sqlNumber, 1);
});

test("Research header switches across Browse, SQL and Agent; sidebar creates new Research; teardown closes session", async (t) => {
  const ui = await mountAgentWorkspace(t);

  assert.ok(document.querySelector('header input[aria-label="Address or query"]') === null);
  assert.ok(document.querySelector('[role="toolbar"][aria-label="Browse toolbar"]') === null);
  assert.ok(ui.findButton("Browse") !== null);
  assert.ok(ui.findButton("SQL") !== null);
  assert.ok(ui.findButton("Agent") !== null);

  await ui.click("Agent");
  assert.equal(ui.getResearch().active.view, "agent");
  assert.ok(document.querySelector('header input[aria-label="Address or query"]') === null);
  assert.ok(document.querySelector('[role="toolbar"][aria-label="Browse toolbar"]') === null);

  await ui.click("SQL");
  assert.equal(ui.getResearch().active.view, "sql");

  await ui.click("Agent");
  assert.equal(ui.getResearch().active.view, "agent");

  await ui.click("Browse");
  assert.equal(ui.getResearch().active.view, "browse");

  await ui.click("Toggle sidebar");
  await ui.click("New research");
  await ui.click("Agent");

  assert.equal(ui.getResearch().researches.length, 2);
  assert.equal(ui.getResearch().active.view, "agent");
  assert.ok(document.querySelector('header input[aria-label="Address or query"]') === null);
  assert.ok(document.querySelector('[role="toolbar"][aria-label="Browse toolbar"]') === null);

  const agentResearchId = ui.getResearch().active.id;
  const textarea = [...document.querySelectorAll('textarea[aria-label="Ask Agent"]')].find(
    (el) => !el.closest("[hidden]"),
  );
  assert.ok(textarea);
  await act(async () => {
    ui.setInputValue(textarea, "Hello corpus");
  });
  await ui.click("Send");
  assert.equal(ui.mockAgent.calls.startSession.length, 1);
  const startedSessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await ui.menu("go-browse");
  assert.equal(ui.getResearch().active.view, "browse");
  assert.equal(ui.getResearch().active.id, agentResearchId);
  await ui.menu("go-agent");
  assert.equal(ui.getResearch().active.id, agentResearchId);
  assert.equal(ui.getResearch().active.view, "agent");

  await act(async () => {
    ui.getResearch().closeResearch(agentResearchId);
  });
  await flush();
  assert.deepEqual(ui.mockAgent.calls.closeSession, [startedSessionId]);

  await ui.menu("go-agent");
  const nextAgentId = ui.getResearch().active.id;
  const textarea2 = [...document.querySelectorAll('textarea[aria-label="Ask Agent"]')].find(
    (el) => !el.closest("[hidden]"),
  );
  await act(async () => {
    ui.setInputValue(textarea2, "Check peer switch teardown");
  });
  await ui.click("Send");
  assert.equal(ui.mockAgent.calls.startSession.length, 2);
  const secondSessionId = ui.mockAgent.calls.startSession[1].sessionId;
  assert.equal(ui.getResearch().active.id, nextAgentId);

  await ui.rerenderScope({ generation: 2, networkId: "net-2" });
  assert.ok(ui.mockAgent.calls.closeSession.includes(secondSessionId));
});

test("no-harness state shows setup guidance and rescans when Rescan is clicked", async (t) => {
  const mockAgent = createMockAgentBridge([
    {
      id: "claude",
      displayName: "Claude Code",
      available: false,
      isClaude: true,
      detail: "Install Claude Code (`claude`) and sign in",
    },
  ]);
  const ui = await mountAgentWorkspace(t, { mockAgent });

  await ui.click("Agent");
  assert.match(ui.text(), /Connect a local AI assistant/);
  assert.match(ui.text(), /Install Claude Code/);
  assert.ok(document.querySelector('textarea[aria-label="Ask Agent"]') === null);

  mockAgent.setHarnesses([
    {
      id: "claude",
      displayName: "Claude Code",
      available: true,
      isClaude: true,
      detail: "Ready",
    },
  ]);

  await ui.click("Rescan");
  assert.ok(mockAgent.calls.harnesses >= 2);
  assert.equal(mockAgent.calls.harnessRefresh[0], false);
  assert.equal(mockAgent.calls.harnessRefresh.at(-1), true);
  assert.ok(document.querySelector('textarea[aria-label="Ask Agent"]') !== null);

  const beforeFocus = mockAgent.calls.harnessRefresh.length;
  window.dispatchEvent(new window.Event("focus"));
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.ok(mockAgent.calls.harnessRefresh.length > beforeFocus);
  assert.equal(mockAgent.calls.harnessRefresh.at(-1), false);
});

function pricingPage() {
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "Plans.",
  };

  const controlImpl = {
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
      elapsedMs: 10,
    }),
    sql: async (sqlText) => {
      if (sqlText.includes("JOIN documents")) {
        return {
          indexingUncertain: false,
          coverage: "1/1 indexers answered",
          columns: ["text", "parse_error"],
          rows: [["<h1>Plans</h1>", null]],
          elapsedMs: 5,
        };
      }
      if (sqlText.toLowerCase().includes("count(*)")) {
        if (sqlText.includes("JOIN json")) {
          return {
            indexingUncertain: false,
            coverage: "1/1 indexers answered",
            columns: ["total"],
            rows: [[0]],
            elapsedMs: 4,
          };
        }
        return {
          indexingUncertain: false,
          coverage: "1/1 indexers answered",
          columns: ["total"],
          rows: [[1]],
          elapsedMs: 4,
        };
      }
      if (sqlText.includes("JOIN dom")) {
        return {
          indexingUncertain: false,
          coverage: "1/1 indexers answered",
          columns: ["node_index", "depth", "kind", "name", "attributes", "text"],
          rows: [[4, 2, "element", "h1", "{}", "Enterprise £99"]],
          elapsedMs: 6,
        };
      }
      if (sqlText.includes("FROM captures")) {
        return {
          indexingUncertain: false,
          coverage: "1/1 indexers answered",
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
              90,
              512,
              true,
              "sha-1",
              hit.url,
              "peer-1",
              "fleet-1",
              null,
            ],
          ],
          elapsedMs: 8,
        };
      }
      return {
        indexingUncertain: false,
        coverage: "1/1 indexers answered",
        columns: ["site", "pages"],
        rows: [["acme.example", 42]],
        elapsedMs: 9,
      };
    },
  };

  return { hit, controlImpl };
}

async function highlightPrices(t, answer, { parseError = null, views = [], saveView, similar, harnesses, onDocument } = {}) {
  const { hit, controlImpl } = pricingPage();
  const base = controlImpl.sql;
  const saved = [];
  const items = ["Free", "Team", "Pro"].map((name) => `<li class="plan"><h3>${name}</h3></li>`).join("");
  controlImpl.listViews = async () => views;
  controlImpl.saveView = async (_, request) => {
    if (saveView) return saveView(request);
    saved.push(request);
    return { ...request, columns: [] };
  };
  controlImpl.sql = async (sql, ...rest) => {
    const reply = { indexingUncertain: false, coverage: "1/1 indexers answered", elapsedMs: 1 };
    if (sql.includes("WITH own AS")) {
      await similar;
      return { ...reply, columns: ["capture_id", "url"], rows: [["cap-9", "https://acme.example/old"]] };
    }
    if (sql.includes("AS found")) return { ...reply, ...(await answer(sql)) };
    if (sql.includes("JOIN documents")) {
      const text = `<ul>${items}</ul><p>A closing remark.</p>`;
      if (onDocument) return { ...reply, columns: ["text", "parse_error"], ...(await onDocument(text)) };
      return { ...reply, columns: ["text", "parse_error"], rows: [[text, parseError]] };
    }
    return base(sql, ...rest);
  };
  const ui = await mountAgentWorkspace(t, {
    controlImpl,
    mockAgent: harnesses !== undefined ? createMockAgentBridge(harnesses) : undefined,
  });
  window.Range.prototype.getBoundingClientRect = () => ({ top: 10, bottom: 20, left: 30 });
  global.CSS = { highlights: new Map() };
  global.Highlight = class extends Set {
    get ranges() {
      return [...this];
    }
  };
  t.after(() => {
    delete global.CSS;
    delete global.Highlight;
  });
  await act(async () => ui.getResearch().submitBrowse(ui.getResearch().active.id, hit.url));
  await flush();
  const highlight = (index = 1) =>
    act(async () => {
      document.getSelection().selectAllChildren(document.querySelectorAll(".owc-reader h3")[index]);
      document.dispatchEvent(new window.Event("selectionchange"));
      await new Promise((resolve) => setTimeout(resolve, 150));
    });
  await highlight();
  return { ui, hit, saved, highlight };
}

const tinted = (name) => [...(global.CSS.highlights.get(name)?.ranges ?? [])].map((range) => range.toString());
const nameView = (ui, name) =>
  act(async () => ui.setInputValue(document.querySelector('input[aria-label="View name"]'), name));

const viewReply = async (ui, text, { checked = true } = {}) => {
  const { sessionId, tabId } = ui.mockAgent.calls.startViewProposal.at(-1);
  await act(async () => {
    if (checked) {
      const call = { id: "check", name: "mcp__owc__sql" };
      ui.mockAgent.emit({ sessionId, tabId, event: { type: "toolCall", ...call, rawInput: { query: "SELECT 1" } } });
      ui.mockAgent.emit({
        sessionId,
        tabId,
        event: { type: "toolCallUpdate", ...call, status: "completed", outputText: JSON.stringify({ total_rows: 1, returned_rows: 1, rows: [[1]] }) },
      });
    }
    ui.mockAgent.emit({ sessionId, tabId, event: { type: "textDelta", text } });
    ui.mockAgent.emit({ sessionId, tabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();
};
const viewTable = () => document.querySelector('table[aria-label="Everything like the highlight"]')?.textContent;
const viewName = () => document.querySelector('input[aria-label="View name"]').value;

test("the AI makes a view from the page itself, and only a click starts it", async (t) => {
  const previews = [];
  const { ui, hit, saved, highlight } = await highlightPrices(t, (sql) => {
    previews.push(sql);
    if (sql.includes("count(*) AS total")) return { columns: ["total", "pages", "here"], rows: [[557, 52, 3]] };
    const rows = sql.includes("url <>") ? [["Basic", "https://acme.example/old"]] : [["Free", hit.url], ["Team", hit.url]];
    return { columns: ["title", "url"], rows };
  });
  const { calls } = ui.mockAgent;
  assert.equal(calls.startViewProposal.length, 0);
  await ui.click("Make into a view");
  assert.match(ui.text(), /Reading what you highlighted/);
  assert.equal(viewTable(), undefined);
  assert.ok(ui.findButton("Save view").disabled);
  assert.deepEqual(previews, []);
  assert.equal(calls.prompt.length, 1);
  assert.doesNotMatch(calls.prompt[0].prompt, /Team/);
  assert.equal(calls.prompt[0].contexts.length, 1);
  const [context] = calls.prompt[0].contexts;
  assert.equal(context.captureId, "cap-1");
  assert.equal(context.selections[0].selectedText, "Team");
  assert.match(context.excerpt, /<li class="plan"><h3>Free.*Team.*Pro/);
  assert.deepEqual(context.similar, [{ captureId: "cap-9", url: "https://acme.example/old" }]);
  assert.doesNotMatch(JSON.stringify(context), /SELECT/);

  await viewReply(ui, "One row for each plan.\n\n```sql\n-- plans\nSELECT BETTER;\n```");
  assert.match(ui.text(), /557 rows.*3 on this page · 554 on 51 other pages/);
  assert.match(viewTable(), /titlesaved pageTeam.*Free.*Basic/);
  assert.ok(!ui.findButton("Try again"));
  assert.ok(!ui.findButton("Improve with AI"));
  assert.ok(!ui.findButton("Find with AI"));
  assert.equal(viewName(), "plans");
  await nameView(ui, "Price plans");
  await ui.click("Save view");
  assert.deepEqual(
    [saved[0].name, saved[0].sql, saved[0].description, saved[0].create_only],
    ["price_plans", "SELECT BETTER", "One row for each plan.", true],
  );
  const button = document.querySelector('input[aria-label="View name"] + button');
  assert.equal(button.textContent.trim(), "Saved");
  assert.equal(viewName(), "price_plans");
  assert.ok(document.querySelector('input[aria-label="View name"]').readOnly);
  await act(async () => button.click());
  assert.equal(ui.getResearch().active.view, "browse");
  await act(() => new Promise((resolve) => setTimeout(resolve, 1300)));
  assert.equal(button.textContent.trim(), "Open in SQL");
  assert.ok(document.contains(button));
  assert.equal(saved.length, 1);
  await act(async () => button.click());
  assert.match(ui.getResearch().active.sql.sql, /views\.price_plans/);
  await ui.click("Browse");
  assert.equal(calls.closeSession.length, 1);
  await ui.click("Continue in chat");
  assert.deepEqual(ui.getResearch().active.agent.contexts.map((chip) => chip.label).slice(1), ["views.price_plans"]);
  await ui.click("Browse");

  await highlight(0);
  await act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  assert.ok(!ui.findButton("Make into a view"));
  assert.deepEqual(tinted("owc-kept"), ["Team"]);
  const tray = document.querySelector('section[aria-label="New view"]');
  const reader = document.querySelector(".owc-reader");
  await ui.click("Rows");
  assert.ok(tray.hidden && reader.closest("[hidden]"));
  await ui.click("Content");
  assert.ok(document.contains(tray) && document.contains(reader) && !tray.hidden);
  await ui.click("Close view");
  assert.ok(!document.contains(tray));
  assert.deepEqual(tinted("owc-kept"), []);
});

test("without an available AI harness, a highlight offers only Ask, which opens Agent", async (t) => {
  for (const [label, harnesses] of [
    ["no harness", []],
    ["only unavailable harness", [{ id: "claude", displayName: "Claude Code", available: false, isClaude: true, detail: "Install Claude Code" }]],
  ]) {
    await t.test(label, async (t) => {
      const { ui } = await highlightPrices(t, () => ({ columns: [], rows: [] }), { harnesses });
      assert.ok(!ui.findButton("Make into a view"));
      assert.ok(ui.findButton("Ask"));
      await ui.click("Ask");
      const { agent, view } = ui.getResearch().active;
      assert.equal(view, "agent");
      assert.equal(agent.contexts[0].selections[0].selectedText, "Team");
      assert.equal(ui.mockAgent.calls.startViewProposal.length, 0);
    });
  }
});

test("stale harness availability refreshes on a new highlight and a failed rescan clears prior availability", async (t) => {
  const ready = [{ id: "claude", displayName: "Claude Code", available: true, isClaude: true, detail: "Ready" }];
  const missing = [{ id: "claude", displayName: "Claude Code", available: false, isClaude: true, detail: "Install Claude Code" }];
  const advanceTime = (t, ms) => {
    const realNow = Date.now;
    let offset = 0;
    Date.now = () => realNow() + offset;
    t.after(() => {
      Date.now = realNow;
    });
    return (delta = ms) => {
      offset += delta;
    };
  };

  await t.test("newly installed harness appears after cache goes stale", async (t) => {
    const step = advanceTime(t, 90_000);
    const { ui, highlight } = await highlightPrices(t, () => ({ columns: [], rows: [] }), { harnesses: missing });
    assert.ok(!ui.findButton("Make into a view"));
    ui.mockAgent.setHarnesses(ready);
    step();
    await highlight(0);
    await flush();
    assert.equal(ui.mockAgent.calls.harnessRefresh.at(-1), true);
    assert.ok(ui.findButton("Make into a view"));
  });

  await t.test("removed harness stops offering Make into a view after cache goes stale", async (t) => {
    const step = advanceTime(t, 90_000);
    const { ui, highlight } = await highlightPrices(t, () => ({ columns: [], rows: [] }), { harnesses: ready });
    assert.ok(ui.findButton("Make into a view"));
    ui.mockAgent.setHarnesses(missing);
    step();
    await highlight(0);
    await flush();
    assert.ok(!ui.findButton("Make into a view"));
    assert.ok(ui.findButton("Ask"));
  });

  await t.test("failed rescan does not keep stale positive availability and recovers on next success", async (t) => {
    const step = advanceTime(t, 90_000);
    const { ui, highlight } = await highlightPrices(t, () => ({ columns: [], rows: [] }), { harnesses: ready });
    assert.ok(ui.findButton("Make into a view"));
    ui.mockAgent.setHarnesses(new Error("could not scan PATH"));
    step();
    await highlight(0);
    await flush();
    assert.ok(!ui.findButton("Make into a view"));
    assert.ok(ui.findButton("Ask"));
    ui.mockAgent.setHarnesses(ready);
    await highlight(2);
    await flush();
    assert.ok(ui.findButton("Make into a view"));
  });

  await t.test("unchanged open highlight keeps Make into a view across 30s expiry and refreshes in background", async (t) => {
    const step = advanceTime(t, 30_001);
    const realSetTimeout = globalThis.setTimeout;
    const realClearTimeout = globalThis.clearTimeout;
    const realSetInterval = globalThis.setInterval;
    const realClearInterval = globalThis.clearInterval;
    const timeouts = new Map();
    const intervals = new Map();
    let nextId = 100_000;
    globalThis.setTimeout = (fn, ms, ...args) => {
      if (ms >= 30_000) {
        const id = nextId++;
        timeouts.set(id, () => fn(...args));
        return id;
      }
      return realSetTimeout(fn, ms, ...args);
    };
    globalThis.clearTimeout = (id) => {
      if (timeouts.delete(id)) return;
      realClearTimeout(id);
    };
    globalThis.setInterval = (fn, ms, ...args) => {
      if (ms >= 30_000) {
        const id = nextId++;
        intervals.set(id, () => fn(...args));
        return id;
      }
      return realSetInterval(fn, ms, ...args);
    };
    globalThis.clearInterval = (id) => {
      if (intervals.delete(id)) return;
      realClearInterval(id);
    };
    t.after(() => {
      globalThis.setTimeout = realSetTimeout;
      globalThis.clearTimeout = realClearTimeout;
      globalThis.setInterval = realSetInterval;
      globalThis.clearInterval = realClearInterval;
    });

    const { ui } = await highlightPrices(t, () => ({ columns: [], rows: [] }), { harnesses: ready });
    assert.ok(ui.findButton("Make into a view"));
    const initialCalls = ui.mockAgent.calls.harnesses;
    assert.ok(timeouts.size > 0);
    assert.ok(intervals.size > 0);

    step();
    await act(async () => {
      for (const [id, run] of [...timeouts]) {
        timeouts.delete(id);
        run();
      }
    });
    await flush();
    assert.ok(ui.findButton("Make into a view"));

    await act(async () => {
      for (const run of [...intervals.values()]) run();
    });
    await flush();
    assert.ok(ui.mockAgent.calls.harnesses > initialCalls);
    assert.ok(ui.findButton("Make into a view"));

    ui.mockAgent.setHarnesses(missing);
    await act(async () => {
      for (const run of [...intervals.values()]) run();
    });
    await flush();
    assert.ok(!ui.findButton("Make into a view"));
    assert.ok(ui.findButton("Ask"));
  });
});

test("a view that is still loading cannot be saved", async (t) => {
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  const { ui } = await highlightPrices(t, async (sql) => {
    await held;
    return sql.includes("count(*) AS total")
      ? { columns: ["total", "pages", "here"], rows: [[9, 3, 3]] }
      : { columns: ["title", "url"], rows: [["Team", "x"]] };
  });
  await ui.click("Make into a view");
  await nameView(ui, "plans");
  await viewReply(ui, "Plans.\n\n```sql\nSELECT BETTER\n```");
  assert.ok(ui.findButton("Save view").disabled);
  release();
  await flush();
  assert.match(ui.text(), /9 rows/);
  assert.equal(ui.findButton("Save view").disabled, false);
  await ui.click("Close view");
  assert.equal(ui.mockAgent.calls.closeSession.length, 1);
});

const planRows = (sql) =>
  sql.includes("count(*) AS total")
    ? { columns: ["total", "pages", "here"], rows: [[4, 1, 3]] }
    : { columns: ["title", "url"], rows: sql.includes("url <>") ? [] : [["Team", "x"]] };

test("SQL error, zero rows on this page and a refusal show why with no table, disabled save, Try again and Continue in chat", async (t) => {
  const { ui, saved } = await highlightPrices(t, (sql) => {
    if (sql.includes("BROKEN")) throw "no such column: prices";
    if (sql.includes("ELSEWHERE") && sql.includes("count(*) AS total")) return { columns: ["total", "pages", "here"], rows: [[9, 3, 0]] };
    return planRows(sql);
  });
  await ui.click("Make into a view");
  assert.ok(!ui.findButton("Continue in chat"));
  assert.ok(!ui.findButton("Try again"));

  await viewReply(ui, "Plans.\n\n```sql\n-- plans\nSELECT BROKEN\n```");
  assert.match(ui.text(), /No view yet/);
  assert.match(ui.text(), /did not run\. no such column: prices/);
  assert.equal(viewTable(), undefined);
  assert.equal(viewName(), "");
  await nameView(ui, "plans");
  assert.ok(ui.findButton("Save view").disabled);
  assert.ok(ui.findButton("Try again"));
  assert.ok(ui.findButton("Continue in chat"));
  assert.ok(!ui.findButton("Improve with AI"));
  assert.ok(!ui.findButton("Find with AI"));

  await ui.click("Try again");
  await viewReply(ui, "Plans.\n\n```sql\nSELECT ELSEWHERE\n```");
  assert.match(ui.text(), /No view yet/);
  assert.match(ui.text(), /has no rows for this page/);
  assert.equal(viewTable(), undefined);
  assert.ok(ui.findButton("Save view").disabled);
  assert.ok(ui.findButton("Try again"));
  assert.ok(ui.findButton("Continue in chat"));

  await ui.click("Try again");
  await viewReply(ui, "The pages differ too much.");
  assert.match(ui.text(), /No view yet/);
  assert.match(ui.text(), /The pages differ too much\./);
  assert.equal(viewTable(), undefined);
  assert.ok(ui.findButton("Save view").disabled);
  assert.ok(ui.findButton("Try again"));
  await ui.click("Continue in chat");
  const { agent, view } = ui.getResearch().active;
  assert.equal(view, "agent");
  assert.equal(agent.draft, "Make a view of everything like this: ");
  assert.equal(agent.contexts.length, 1);
  assert.equal(agent.contexts[0].selections[0].selectedText, "Team");

  await ui.click("Browse");
  await ui.click("Try again");
  await viewReply(ui, "Plans.\n\n```sql\nSELECT BETTER\n```");
  assert.match(ui.text(), /4 rows/);
  assert.match(viewTable(), /Team/);
  assert.ok(!ui.findButton("Try again"));
  assert.equal(ui.findButton("Save view").disabled, false);
  await ui.click("Save view");
  assert.equal(saved[0].sql, "SELECT BETTER");
});

test("a view the AI did not check says so, takes an unused name, and a failed save says why", async (t) => {
  const { ui } = await highlightPrices(t, planRows, {
    views: [{ name: "plans", sql: "SELECT 1", description: "", columns: [] }],
    saveView: async () => {
      await new Promise((resolve) => setTimeout(resolve, 300));
      throw "views.plans_2 already exists";
    },
  });
  await ui.click("Make into a view");
  await viewReply(ui, "Plans.\n\n```sql\n-- plans\nSELECT BETTER\n```", { checked: false });
  assert.match(ui.text(), /did not check other saved pages/);
  assert.equal(viewName(), "plans_2");
  await ui.click("Save view");
  await act(() => new Promise((resolve) => setTimeout(resolve, 200)));
  assert.ok(ui.findButton("Saving"));
  await act(() => new Promise((resolve) => setTimeout(resolve, 200)));
  assert.ok(ui.findButton("Save view"));
  assert.match(ui.text(), /views\.plans_2 already exists/);
  assert.equal(ui.findButton("Close view").disabled, false);
});

test("a view keeps the AI's column notes and drops those that would block saving", async (t) => {
  const { ui, saved } = await highlightPrices(t, planRows);
  await ui.click("Make into a view");
  const notes = `-- title: Plan name:\tas shown\n-- price: Not a column\n-- url: ${"é".repeat(129)}`;
  await viewReply(ui, `Plans.\n\n\`\`\`sql\n-- plans\n${notes}\n-- Cheapest first\nSELECT BETTER\n\`\`\``);
  const headers = [...document.querySelectorAll('table[aria-label="Everything like the highlight"] th[title]')];
  assert.deepEqual(headers.map((header) => [header.textContent, header.title]), [["title", "Plan name: as shown"]]);
  await ui.click("Save view");
  assert.equal(saved[0].name, "plans");
  assert.equal(saved[0].sql, "-- Cheapest first\nSELECT BETTER");
  assert.deepEqual(saved[0].column_descriptions, { title: "Plan name: as shown" });
});

test("a view that already exists is shown as saved", async (t) => {
  const { ui } = await highlightPrices(t, planRows, {
    views: [{ name: "plans", sql: "SELECT 1", description: "", columns: [] }],
  });
  await ui.click("Make into a view");
  await viewReply(ui, "Every plan.\n\n```sql\nSELECT * FROM views.plans\n```");
  assert.match(ui.text(), /Already saved/);
  assert.equal(viewName(), "plans");
  assert.match(viewTable(), /Team/);
  assert.ok(!ui.findButton("Save view"));
  await ui.click("Continue in chat");
  assert.equal(ui.getResearch().active.agent.contexts[1].label, "views.plans");
});

test("the highlighted record comes first however many the page has", async (t) => {
  const { ui } = await highlightPrices(t, (sql) => {
    if (sql.includes("count(*) AS total")) return { columns: ["total", "pages", "here"], rows: [[40, 1, 40]] };
    if (sql.includes("url <>")) return { columns: ["title", "url"], rows: [] };
    return { columns: ["title", "url"], rows: Array.from({ length: 40 }, (_, n) => [n === 39 ? "Team" : `Team ${n}`, "x"]) };
  });
  await ui.click("Make into a view");
  await viewReply(ui, "Plans.\n\n```sql\nSELECT BETTER\n```");
  const rows = [...document.querySelectorAll('table[aria-label="Everything like the highlight"] tbody tr')];
  assert.equal(rows.length, 25);
  assert.match(rows[0].textContent, /^Team/);
  assert.equal(rows[0].getAttribute("aria-selected"), "true");
});

test("Cancel and Escape close the view panel without falling back, and Escape ignores hidden panels", async (t) => {
  await t.test("Cancel closes the panel", async (t) => {
    const { ui } = await highlightPrices(t, planRows);
    await ui.click("Make into a view");
    await ui.click("Cancel");
    assert.equal(ui.mockAgent.calls.closeSession.length, 1);
    assert.equal(document.querySelector('section[aria-label="New view"]'), null);
    assert.equal(viewTable(), undefined);
  });

  await t.test("Escape closes the panel only while visible and stops late prompts", async (t) => {
    let release;
    const held = new Promise((resolve) => {
      release = resolve;
    });
    const { ui } = await highlightPrices(t, planRows, { similar: held });
    const escape = () =>
      act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    await ui.click("Make into a view");
    await ui.click("SQL");
    await escape();
    assert.equal(ui.mockAgent.calls.closeSession.length, 0);
    await ui.click("Browse");
    await escape();
    assert.equal(ui.mockAgent.calls.closeSession.length, 1);
    assert.equal(document.querySelector('section[aria-label="New view"]'), null);
    release();
    await flush();
    assert.equal(ui.mockAgent.calls.prompt.length, 0);
    assert.equal(viewTable(), undefined);
  });

  await t.test("closing the panel during a document retry never starts the AI", async (t) => {
    let calls = 0;
    let release;
    const held = new Promise((resolve) => {
      release = resolve;
    });
    const { ui } = await highlightPrices(t, planRows, {
      onDocument: async (text) => {
        calls += 1;
        if (calls === 2) throw new Error("document read timed out");
        if (calls === 3) await held;
        return { rows: [[text, null]] };
      },
    });
    await ui.click("Make into a view");
    await viewReply(ui, "Plans.\n\n```sql\nSELECT BETTER\n```");
    assert.equal(ui.mockAgent.calls.startViewProposal.length, 1);
    assert.equal(ui.mockAgent.calls.prompt.length, 1);

    await act(async () => {
      await ui.queryClient.refetchQueries({ queryKey: ["browse", "document"] });
    });
    await flush();
    const tray = document.querySelector('section[aria-label="New view"]');
    assert.match(tray.textContent, /document read timed out/);
    const retryButton = [...tray.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Try again");
    assert.ok(retryButton);
    await act(async () => retryButton.click());
    await ui.click("Close view");
    assert.equal(document.querySelector('section[aria-label="New view"]'), null);

    release();
    await flush();
    assert.equal(ui.mockAgent.calls.startViewProposal.length, 1);
    assert.equal(ui.mockAgent.calls.prompt.length, 1);
  });
});

test("a page that could not be parsed never reaches the AI", async (t) => {
  const { ui } = await highlightPrices(
    t,
    (sql) => (sql.includes("count(*) AS total") ? { columns: ["total", "pages", "here"], rows: [[4, 1, 3]] } : { columns: ["title", "url"], rows: [] }),
    { parseError: "document_malformed" },
  );
  await ui.click("Make into a view");
  await flush();
  assert.match(ui.text(), /could not be parsed \(document_malformed\)/);
  assert.equal(ui.mockAgent.calls.startViewProposal.length, 0);
  assert.equal(viewTable(), undefined);
  assert.ok(ui.findButton("Save view").disabled);
  assert.ok(!ui.findButton("Try again"));
  assert.ok(!ui.findButton("Continue in chat"));
});

test("Ask attaches each highlight to the chat, and Escape puts everything away", async (t) => {
  const { ui, highlight } = await highlightPrices(t, () => ({ columns: [], rows: [] }));
  await act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  assert.ok(!ui.findButton("Make into a view"));
  await highlight(0);
  await ui.click("Ask");
  await ui.click("Browse");
  await highlight(2);
  await ui.click("Ask");
  const { contexts } = ui.getResearch().active.agent;
  assert.deepEqual(contexts.map((chip) => chip.selections[0].selectedText), ["Free", "Pro"]);
  assert.equal(ui.mockAgent.calls.prompt.length, 0);
});

test("Browse PageView and Browse RowsView hand off context to Agent, and + Context attaches open tabs", async (t) => {
  const { hit, controlImpl } = pricingPage();
  const ui = await mountAgentWorkspace(t, { controlImpl });

  await act(async () => {
    ui.getResearch().submitBrowse(ui.getResearch().active.id, hit.url);
  });
  await flush();

  assert.match(ui.text(), /Acme Pricing/);
  await ui.click("Ask Agent");

  assert.equal(ui.getResearch().researches.length, 1);
  assert.equal(ui.getResearch().active.view, "agent");
  assert.equal(ui.getResearch().active.agent.contexts.length, 1);
  assert.equal(ui.getResearch().active.agent.contexts[0].url, hit.url);
  assert.equal(ui.getResearch().active.agent.contexts[0].captureId, "cap-1");

  await ui.click("Browse");

  await ui.click("Rows");
  const rowCell = [...document.querySelectorAll("td")].find((td) => td.textContent.includes("Enterprise £99"));
  assert.ok(Boolean(rowCell));
  await act(async () => {
    rowCell.dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true, button: 0 }));
  });
  await flush();

  const selectedRowSection = document.querySelector('section[aria-label="Selected row"]');
  assert.ok(selectedRowSection !== null);
  const rowAskButton = [...selectedRowSection.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Ask Agent"),
  );
  assert.ok(Boolean(rowAskButton));
  await act(async () => {
    rowAskButton.click();
  });
  await flush();

  assert.equal(ui.getResearch().active.view, "agent");
  const rowChip = ui.getResearch().active.agent.contexts.find((chip) => chip.kind === "browse" && chip.row);
  assert.ok(Boolean(rowChip));
  assert.equal(rowChip.row.table, "dom");
  assert.equal(rowChip.row.fields.text, "Enterprise £99");

  let sqlResearchId;
  await act(async () => {
    sqlResearchId = ui.getResearch().openSql("SELECT site, COUNT(*) AS pages FROM pages GROUP BY site");
  });
  await flush();
  await act(async () => {
    ui.getResearch().runSql(sqlResearchId);
  });
  await flush();

  await ui.click("Agent");
  assert.equal(ui.getResearch().active.view, "agent");
  await ui.click("Context");
  await ui.click("SQL · pages");
  const sqlChip = ui.getResearch().active.agent.contexts.find((chip) => chip.kind === "sql");
  assert.ok(Boolean(sqlChip));
  assert.match(sqlChip.summary, /1 row/);
  await ui.click("Remove context SQL · pages");
  assert.equal(ui.getResearch().active.agent.contexts.some((chip) => chip.kind === "sql"), false);
  assert.equal(ui.getResearch().active.agent.contexts[0].kind, "browse");

  const textarea = [...document.querySelectorAll('textarea[aria-label="Ask Agent"]')].find(
    (el) => !el.closest("[hidden]"),
  );
  assert.ok(Boolean(textarea));
  await act(async () => {
    ui.setInputValue(textarea, "Explain this pricing page");
  });
  await ui.click("Send");

  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  assert.equal(ui.mockAgent.calls.prompt[0].prompt, "Explain this pricing page");
  assert.equal(ui.mockAgent.calls.prompt[0].contexts.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[0].contexts[0].kind, "browse");
  assert.equal(ui.mockAgent.calls.prompt[0].contexts[0].url, "https://acme.example/pricing");
  assert.equal(ui.mockAgent.calls.prompt[0].contexts[1].kind, "browse");
  assert.equal(ui.mockAgent.calls.prompt[0].contexts[1].row.table, "dom");
});

test("Agent streams text, renders SQL card, handles Crawl approval and live progress, renders VisualCard and Floating Outputs Island, and supports Stop", async (t) => {
  const crawlStatusCalls = [];
  const controlImpl = {
    query: async (input) => ({
      mode: "navigation",
      targetUrl: input,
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
    sql: async () => ({
      indexingUncertain: false,
      coverage: "2 of 2 indexers answered",
      columns: ["url", "title"],
      rows: [["https://acme.example/docs", "Acme Docs"]],
      elapsedMs: 11,
    }),
    crawlStatus: async (_scope, key) => {
      crawlStatusCalls.push(key);
      return {
        site: "acme.example",
        name: "crawl-1",
        pattern: "acme.example/docs/*",
        from: "https://acme.example/docs/",
        limit: 10,
        began: "2026-12-21T10:00:00Z",
        state: "finished",
        ended: "2026-12-21T10:01:00Z",
        updated: "2026-12-21T10:01:00Z",
        last_known: false, ready_last_known: false, reason: null,
        captures: 10,
        ready_captures: 10,
        places: 10, redirects: 0, flagged: 0, moved: null, lost: false,
        text: "Finished",
      };
    },
  };

  const ui = await mountAgentWorkspace(t, { controlImpl });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  assert.ok(document.querySelector('[aria-label^="Outputs"]') === null);

  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Inspect acme.example docs and crawl missing pages");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "ready", displayName: "Claude Code" },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "textDelta", text: "See [Acme Docs](https://acme.example/docs) for details." },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCall",
        id: "sql-1",
        name: "mcp__owc__sql",
        rawInput: { query: "SELECT url, title FROM pages WHERE site = 'acme.example'" },
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "sql-1",
        name: "mcp__owc__sql",
        status: "completed",
        outputText: JSON.stringify({
          total_rows: 1,
          returned_rows: 1,
          elapsed_ms: 11,
          coverage: { kind: "local", summary: "No collection data read." },
        }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "vis-1",
        name: "mcp__owc__visualize",
        status: "completed",
        outputText: JSON.stringify({
          title: "Acme documentation pages",
          kind: "table",
          sql: "SELECT url, title FROM pages WHERE site = 'acme.example'",
          spec: { url_column: "url" },
          columns: ["url", "title"],
          total_rows: 1,
          sample_rows: [["https://acme.example/docs", "Acme Docs"]],
          elapsed_ms: 11,
        }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "req-approve",
        toolName: "mcp__owc__crawl",
        rawInput: {
          crawls: [{ from: "https://acme.example/docs/", pattern: "acme.example/docs/*", limit: 10 }],
        },
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "req-decline",
        toolName: "mcp__owc__crawl",
        rawInput: { crawls: [{ pattern: "acme.example/blog/*", limit: 50 }] },
      },
    });
  });
  await flush();

  assert.match(ui.text(), /SQL #1/);
  assert.match(ui.text(), /Acme documentation pages/);
  assert.match(ui.text(), /acme\.example\/docs\/\*/);
  assert.match(ui.text(), /10 pages/);

  const approvalSections = [...document.querySelectorAll('section[aria-label="Crawl approval"]')];
  assert.equal(approvalSections.length, 2);

  const approveBtn = [...approvalSections[0].querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Approve & start"),
  );
  const declineBtn = [...approvalSections[1].querySelectorAll("button")].find((btn) =>
    btn.textContent.trim() === "Decline",
  );
  assert.ok(approveBtn);
  assert.ok(declineBtn);

  await act(async () => {
    approveBtn.click();
    declineBtn.click();
  });
  await flush();

  assert.deepEqual(ui.mockAgent.calls.respondPermission, [
    { sessionId, requestId: "req-approve", allow: true },
    { sessionId, requestId: "req-decline", allow: false },
  ]);

  assert.ok(ui.findButton("Stop") !== null);
  await ui.click("Stop");
  assert.deepEqual(ui.mockAgent.calls.cancelTurn, [sessionId]);

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "crawl-1",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({
          crawls: [{ state: "accepted", crawl: "acme.example/crawl-1", message: "Crawl accepted." }],
        }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "turnDone", stopReason: "end_turn" },
    });
  });
  await flush();

  assert.deepEqual(crawlStatusCalls, ["acme.example/crawl-1"]);
  assert.match(ui.text(), /10 collected · 10 ready to query/);

  const island = document.querySelector('aside[data-outputs-island="true"][aria-label="Outputs"]');
  assert.ok(island !== null);
  assert.match(island.textContent, /acme\.example\/crawl-1/);
  assert.match(island.textContent, /Acme documentation pages/);
  assert.match(island.textContent, /SQL #1/);

  const islandButton = document.querySelector('button[aria-label="Outputs: 1 crawl · 1 visual · 1 SQL"]');
  assert.ok(islandButton !== null);
  assert.match(islandButton.textContent ?? "", /Outputs/);
  assert.match(islandButton.textContent ?? "", /3/);

  const jumpBtn = [...island.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Acme documentation pages"),
  );
  assert.ok(jumpBtn);
  await act(async () => {
    jumpBtn.click();
  });
  await flush();
  assert.equal(global.__lastScrolledId, `agent-visual-${agentTabId}-1`);

  const openSqlBtn = island.querySelector('button[aria-label="Open SQL #1"]');
  assert.ok(openSqlBtn !== null);
  await act(async () => {
    openSqlBtn.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.view, "sql");
  assert.equal(
    ui.getResearch().active.sql.sql,
    "SELECT url, title\nFROM pages\nWHERE site = 'acme.example'",
  );

  await act(async () => {
    ui.getResearch().setResearchView("agent", agentTabId);
  });
  await flush();

  await ui.click("View in Crawls");
  assert.equal(ui.getResearch().operationalView, "crawls");

  await act(async () => {
    ui.getResearch().closeOperational();
  });
  await flush();

  const docsLink = [...document.querySelectorAll("article button")].find((btn) =>
    btn.textContent.includes("Acme Docs"),
  );
  assert.ok(docsLink);
  await act(async () => {
    docsLink.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.view, "browse");
  assert.equal(ui.getResearch().active.browse.draft, "https://acme.example/docs");
});

test("cancelled turn marks running tools as cancelled rather than error", () => {
  const agentState = loader({ "@/lib/control": { control: {} } })("@/features/agent/state");
  const { createAgentTab, startAgentTurn, applyAgentEvent, cancelAgentTurnState } = agentState;

  let tab = createAgentTab("tab-cancel");
  tab = startAgentTurn(tab, "Run a slow query", [], false, 1000);
  tab = applyAgentEvent(
    tab,
    { type: "toolCall", id: "sql-slow", name: "mcp__owc__sql", rawInput: { query: "SELECT * FROM pages" } },
    1500,
  );
  tab = applyAgentEvent(
    tab,
    { type: "toolCall", id: "status-1", name: "mcp__owc__status", rawInput: {} },
    1600,
  );

  const cancelledByTurnDone = applyAgentEvent(tab, { type: "turnDone", stopReason: "cancelled" }, 3000);
  assert.equal(cancelledByTurnDone.lastTurnOutcome, "cancelled");
  assert.equal(cancelledByTurnDone.items.find((i) => i.kind === "sql").status, "cancelled");
  assert.equal(cancelledByTurnDone.items.find((i) => i.kind === "tool").status, "cancelled");
  assert.equal(cancelledByTurnDone.items[0].endedAt, 3000);

  const cancelledByAction = cancelAgentTurnState(tab);
  assert.equal(cancelledByAction.items.find((i) => i.kind === "sql").status, "cancelled");
  assert.equal(cancelledByAction.items.find((i) => i.kind === "tool").status, "cancelled");

  const cancelledToolUpdate = applyAgentEvent(
    tab,
    { type: "toolCallUpdate", id: "sql-slow", name: "mcp__owc__sql", status: "cancelled" },
    2000,
  );
  assert.equal(cancelledToolUpdate.items.find((i) => i.kind === "sql").status, "cancelled");
  assert.equal(cancelledToolUpdate.items.find((i) => i.kind === "sql").error, null);
});

test("routine SQL and status fold into timed summary while failed SQL, visuals and approvals stay unfolded, and OutputsIsland auto-expands folded SQL", async (t) => {
  const controlImpl = {
    sql: async () => ({
      indexingUncertain: false,
      coverage: "1/1 indexers answered",
      columns: ["site", "pages"],
      rows: [["acme.example", 5]],
      elapsedMs: 12,
    }),
  };

  const ui = await mountAgentWorkspace(t, { controlImpl });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Check status and inspect pages");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "ready", displayName: "Claude Code" } });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "toolCall", id: "st-1", name: "mcp__owc__status", rawInput: {} },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "toolCallUpdate", id: "st-1", name: "mcp__owc__status", status: "completed", outputText: "OK" },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "toolCall", id: "sql-1", name: "mcp__owc__sql", rawInput: { query: "SELECT site FROM pages" } },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "sql-1",
        name: "mcp__owc__sql",
        status: "completed",
        outputText: JSON.stringify({
          total_rows: 5,
          returned_rows: 5,
          elapsed_ms: 40,
          coverage: {
            kind: "collection",
            summary: "1 of 2 expected replies answered.",
            answered: 1,
            expected: 2,
            missing_sites: ["beta.example"],
            ready_captures: 5,
            archived_captures: 5,
            awaiting_indexing: 0,
          },
        }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "toolCall", id: "sql-2", name: "mcp__owc__sql", rawInput: { query: "SELECT bad_col FROM pages" } },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "sql-2",
        name: "mcp__owc__sql",
        status: "failed",
        outputText: "No column named bad_col",
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "vis-1",
        name: "mcp__owc__visualize",
        status: "completed",
        outputText: JSON.stringify({
          title: "Site counts",
          kind: "table",
          sql: "SELECT site FROM pages",
          spec: {},
          columns: ["site", "pages"],
          total_rows: 1,
          sample_rows: [["acme.example", 5]],
          elapsed_ms: 12,
        }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "req-1",
        toolName: "mcp__owc__crawl",
        rawInput: { crawls: [{ pattern: "acme.example/*", limit: 5 }] },
      },
    });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  const fold = document.querySelector("[data-work-fold]");
  assert.ok(fold !== null);
  assert.match(fold.textContent, /Ran 1 SQL query and 1 other step · Worked for /);
  assert.match(fold.textContent, /Partial coverage/);
  assert.ok(document.getElementById(`agent-sql-${agentTabId}-1`) === null);
  assert.ok(document.getElementById(`agent-sql-${agentTabId}-2`) !== null);
  assert.match(ui.text(), /No column named bad_col/);
  assert.match(ui.text(), /Site counts/);
  assert.ok(document.querySelector('section[aria-label="Crawl approval"]') !== null);

  const island = document.querySelector('aside[data-outputs-island="true"][aria-label="Outputs"]');
  assert.ok(island !== null);
  const jumpSql1 = [...island.querySelectorAll("button")].find((btn) => btn.textContent.includes("#1"));
  assert.ok(jumpSql1);
  await act(async () => {
    jumpSql1.click();
  });
  await flush();

  assert.ok(document.getElementById(`agent-sql-${agentTabId}-1`) !== null);
  assert.equal(global.__lastScrolledId, `agent-sql-${agentTabId}-1`);
});

test("mid-run follow-ups queue with edit/remove and auto-send on turnDone; failed sends recover draft and show dismissible error banner", async (t) => {
  const ui = await mountAgentWorkspace(t);

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "First question");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;
  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  assert.ok(document.querySelector('[data-live-activity="true"]') !== null);

  await act(async () => {
    ui.setInputValue(textarea, "Draft to edit");
  });
  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 1);
  assert.equal(ui.getResearch().active.agent.draft, "");
  assert.match(ui.text(), /Queued:/);
  assert.match(ui.text(), /Draft to edit/);

  const editBtn = ui.findButton("Edit queued message: Draft to edit");
  assert.ok(editBtn !== null);
  await act(async () => {
    editBtn.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 0);
  assert.equal(ui.getResearch().active.agent.draft, "Draft to edit");

  await act(async () => {
    ui.setInputValue(textarea, "Drop me");
  });
  await ui.click("Queue");
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 1);
  const removeBtn = ui.findButton("Remove queued message: Drop me");
  assert.ok(removeBtn !== null);
  await act(async () => {
    removeBtn.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 0);

  await act(async () => {
    ui.setInputValue(textarea, "Second queued question");
  });
  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await flush();
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 1);

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "textDelta", text: "Answer one." } });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].prompt, "Second queued question");
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 0);

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "textDelta", text: "Answer two." } });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  ui.mockAgent.failNextPrompt("Harness failed to respond\nStack line 1\nStack line 2");
  await act(async () => {
    ui.setInputValue(textarea, "Recover this prompt");
  });
  await ui.click("Send");

  assert.equal(ui.getResearch().active.agent.draft, "Recover this prompt");
  const banner = document.querySelector('[data-agent-error-banner="true"]');
  assert.ok(banner !== null);
  assert.match(banner.textContent, /Harness failed to respond/);
  assert.doesNotMatch(banner.textContent, /Stack line 1/);

  const detailsBtn = ui.findButton("Details");
  assert.ok(detailsBtn !== null);
  await act(async () => {
    detailsBtn.click();
  });
  await flush();
  const detailsPre = banner.querySelector("pre");
  assert.ok(detailsPre !== null);
  assert.match(detailsPre.textContent, /Stack line 1/);
  assert.doesNotMatch(detailsPre.textContent, /Harness failed to respond/);

  const dismissBtn = ui.findButton("Dismiss");
  assert.ok(dismissBtn !== null);
  await act(async () => {
    dismissBtn.click();
  });
  await flush();
  assert.ok(document.querySelector('[data-agent-error-banner="true"]') === null);
});

test("@ mention menu filters and attaches open Browse and SQL tabs, and removes the @query token", async (t) => {
  const hit = {
    url: "https://books.example/catalogue",
    site: "books.example",
    title: "Books Catalogue",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: "Catalogue",
  };
  const controlImpl = {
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
      elapsedMs: 5,
    }),
    sql: async () => ({
      indexingUncertain: false,
      coverage: "1/1 indexers answered",
      columns: ["text", "parse_error"],
      rows: [["<h1>Books</h1>", null]],
      elapsedMs: 4,
    }),
  };

  const ui = await mountAgentWorkspace(t, { controlImpl });

  await act(async () => {
    ui.getResearch().submitBrowse(ui.getResearch().active.id, hit.url);
  });
  await flush();

  await act(async () => {
    ui.getResearch().openSql("SELECT site FROM pages LIMIT 10");
  });
  await flush();

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const textarea = [...document.querySelectorAll('textarea[aria-label="Ask Agent"]')].find(
    (el) => !el.closest("[hidden]"),
  );
  assert.ok(textarea);

  await act(async () => {
    ui.setInputValue(textarea, "Compare @book");
  });
  await flush();

  const listbox = document.querySelector('[role="listbox"][aria-label="Attach context"]');
  assert.ok(listbox !== null);
  assert.match(listbox.textContent, /Books Catalogue/);
  assert.doesNotMatch(listbox.textContent, /SQL · pages/);

  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(ui.getResearch().active.agent.contexts.length, 1);
  assert.equal(ui.getResearch().active.agent.contexts[0].kind, "browse");
  assert.equal(ui.getResearch().active.agent.contexts[0].label, "Books Catalogue");
  assert.equal(ui.getResearch().active.agent.draft, "Compare ");
  assert.ok(document.querySelector('[role="listbox"][aria-label="Attach context"]') === null);

  await act(async () => {
    ui.setInputValue(textarea, "Compare @pages");
  });
  await flush();
  assert.ok(document.querySelector('[role="listbox"][aria-label="Attach context"]') !== null);

  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  await flush();
  assert.ok(document.querySelector('[role="listbox"][aria-label="Attach context"]') === null);
});

test("@ mention attaches a fleet view and keeps its name in the message", async (t) => {
  const view = (name) => ({
    name,
    sql: `SELECT site FROM pages WHERE site = '${name}'`,
    description: "Sites with the most pages",
    updated_at: 1,
    author: "peer-1",
    columns: [{ name: "site", data_type: "Utf8", description: null }],
    uses: [],
    used_by: [],
    error: null,
  });
  const ui = await mountAgentWorkspace(t, {
    controlImpl: { listViews: async () => [view("busiest_hosts"), view("recent_news")] },
  });
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  const options = () => [...document.querySelectorAll('[role="listbox"] [role="option"]')];
  await act(async () => {
    ui.setInputValue(textarea, "Compare @busi");
  });
  await flush();
  assert.equal(options().length, 1);
  assert.match(options()[0].textContent, /views\.busiest_hosts/);

  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await flush();
  assert.equal(options().length, 0);
  assert.equal(ui.getResearch().active.agent.draft, "Compare views.busiest_hosts ");
  assert.equal(textarea.selectionStart, "Compare views.busiest_hosts ".length);

  await act(async () => {
    ui.setInputValue(textarea, "Compare views.busiest_hosts @views");
  });
  await flush();
  assert.equal(options().length, 1);
  assert.match(options()[0].textContent, /views\.recent_news/);

  await act(async () => {
    ui.setInputValue(textarea, "Compare views.busiest_hosts with last week");
  });
  await ui.click("Send");
  const [sent] = ui.mockAgent.calls.prompt;
  assert.match(JSON.stringify(sent), /Compare views\.busiest_hosts with last week/);
  const contexts = sent.contexts;
  assert.equal(contexts.length, 1);
  assert.equal(contexts[0].kind, "view");
  assert.equal(contexts[0].name, "busiest_hosts");
  assert.equal(contexts[0].sql, view("busiest_hosts").sql);
  assert.match(contexts[0].description, /Sites with the most pages/);
});

test("intent-aware timeline follow releases on upward wheel, shows debounced Jump to latest pill, and restores scroll position across tab switches", async (t) => {
  const ui = await mountAgentWorkspace(t);

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Show long answer");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "textDelta", text: "Paragraph one." } });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  const timeline = document.querySelector('[data-agent-timeline="true"]');
  assert.ok(timeline !== null);
  assert.equal(timeline.getAttribute("data-following"), "true");

  Object.defineProperty(timeline, "scrollHeight", { value: 2000, configurable: true });
  Object.defineProperty(timeline, "clientHeight", { value: 500, configurable: true });
  timeline.scrollTop = 1500;

  await act(async () => {
    const wheelEvent = new window.Event("wheel", { bubbles: true });
    Object.defineProperty(wheelEvent, "deltaY", { value: -120 });
    timeline.dispatchEvent(wheelEvent);
  });
  await flush();

  assert.equal(timeline.getAttribute("data-following"), "false");
  assert.ok(ui.findButton("Jump to latest") === null);

  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 180));
  });
  await flush();

  const jumpBtn = ui.findButton("Jump to latest");
  assert.ok(jumpBtn !== null);

  timeline.scrollTop = 420;
  await act(async () => {
    timeline.dispatchEvent(new window.Event("scroll", { bubbles: true }));
  });
  await flush();

  await act(async () => {
    ui.getResearch().setResearchView("browse", agentTabId);
  });
  await flush();

  await act(async () => {
    ui.getResearch().setResearchView("agent", agentTabId);
  });
  await flush();

  assert.equal(timeline.getAttribute("data-following"), "false");
  assert.equal(timeline.scrollTop, 420);

  const jumpBtnAgain = ui.findButton("Jump to latest");
  assert.ok(jumpBtnAgain !== null);
  await act(async () => {
    jumpBtnAgain.click();
  });
  await flush();

  assert.equal(timeline.getAttribute("data-following"), "true");
  assert.ok(ui.findButton("Jump to latest") === null);
});

test("AssistantMarkdown renders GFM tables, nested lists, clickable Browse links, and SQL code blocks with Copy and Open in SQL", async (t) => {
  const controlImpl = {
    query: async (input) => ({
      mode: "navigation",
      targetUrl: input,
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
  };
  const ui = await mountAgentWorkspace(t, { controlImpl });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Render rich markdown");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  const md = [
    "## Findings",
    "",
    "Check [Books](https://books.example/index) and https://news.example/top with ~~old~~ text.",
    "",
    "| Site | Pages |",
    "| --- | ---: |",
    "| books.example | 42 |",
    "",
    "- Parent item",
    "  - Nested detail",
    "",
    "```sql",
    "SELECT site, COUNT(*) FROM pages GROUP BY site;",
    "```",
  ].join("\n");

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "textDelta", text: md } });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  const article = document.querySelector("article");
  assert.ok(article !== null);
  assert.ok(article.querySelector("h2") !== null);
  assert.equal(article.querySelector("h2").textContent, "Findings");
  assert.ok(article.querySelector("del") !== null);
  assert.equal(article.querySelector("del").textContent, "old");

  const table = article.querySelector("table");
  assert.ok(table !== null);
  assert.match(table.textContent, /Site.*Pages.*books\.example.*42/);

  const nestedLists = article.querySelectorAll("ul ul");
  assert.equal(nestedLists.length, 1);
  assert.match(nestedLists[0].textContent, /Nested detail/);

  const copyBtn = [...article.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Copy");
  assert.ok(copyBtn);
  await act(async () => {
    copyBtn.click();
  });
  await flush();
  assert.deepEqual(ui.copiedTexts, ["SELECT site, COUNT(*) FROM pages GROUP BY site;"]);

  const openSqlBtn = [...article.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Open in SQL"),
  );
  assert.ok(openSqlBtn);
  await act(async () => {
    openSqlBtn.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.view, "sql");
  assert.equal(ui.getResearch().active.sql.sql, "SELECT site, COUNT(*)\nFROM pages\nGROUP BY site;");

  await act(async () => {
    ui.getResearch().setResearchView("agent", agentTabId);
  });
  await flush();

  const bareLinkBtn = [...document.querySelectorAll("article button")].find((btn) =>
    btn.textContent.includes("https://news.example/top"),
  );
  assert.ok(bareLinkBtn);
  await act(async () => {
    bareLinkBtn.click();
  });
  await flush();
  assert.equal(ui.getResearch().active.view, "browse");
  assert.equal(ui.getResearch().active.browse.draft, "https://news.example/top");
});

test("off-screen pending crawl approval shows Review crawl request pill that jumps back to approval card", async (t) => {
  const ui = await mountAgentWorkspace(t);

  let ioCallback = null;
  const observedIds = [];
  global.IntersectionObserver = class {
    constructor(cb) {
      ioCallback = cb;
    }
    observe(el) {
      observedIds.push(el.id);
    }
    disconnect() {}
  };
  t.after(() => {
    delete global.IntersectionObserver;
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Crawl books.example");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-offscreen",
        toolName: "mcp__owc__crawl",
        rawInput: { crawls: [{ pattern: "books.example/*", limit: 20 }] },
      },
    });
  });
  await flush();

  assert.equal(observedIds.length, 1);
  const approvalEl = document.getElementById(observedIds[0]);
  assert.ok(approvalEl !== null);

  const timeline = document.querySelector('[data-agent-timeline="true"]');
  assert.ok(timeline !== null);
  Object.defineProperty(timeline, "scrollHeight", { value: 2000, configurable: true });
  Object.defineProperty(timeline, "clientHeight", { value: 500, configurable: true });
  timeline.scrollTop = 1500;
  await act(async () => {
    const wheelEvent = new window.Event("wheel", { bubbles: true });
    Object.defineProperty(wheelEvent, "deltaY", { value: -120 });
    timeline.dispatchEvent(wheelEvent);
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 180));
  });
  await flush();
  assert.ok(ui.findButton("Jump to latest") === null);

  await act(async () => {
    ioCallback([{ target: approvalEl, isIntersecting: false }]);
  });
  await flush();

  const reviewBtn = ui.findButton("Review crawl request");
  assert.ok(reviewBtn !== null);
  assert.ok(ui.findButton("Jump to latest") !== null);
  await act(async () => {
    reviewBtn.click();
  });
  await flush();

  assert.equal(global.__lastScrolledId, observedIds[0]);
});

test("HarnessPicker offers no other harness once session starts and LiveActivityRow suppresses duplicate running SQL row", async (t) => {
  const harnesses = [
    { id: "claude", displayName: "Claude Code", available: true, isClaude: true, detail: "Ready" },
    { id: "codex", displayName: "Codex", available: true, isClaude: false, detail: "Ready" },
  ];
  const ui = await mountAgentWorkspace(t, { mockAgent: createMockAgentBridge(harnesses) });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;

  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Count rows");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  const picker = document.querySelector("[data-harness-picker]");
  assert.match(picker.textContent, /Claude Code/);
  await act(async () => picker.click());
  await flush();
  assert.ok(document.querySelector('[role="group"][aria-label="AI harness"]') === null);
  await act(async () => picker.click());

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "ready", displayName: "Claude Code" } });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCall",
        id: "sql-live-1",
        name: "mcp__owc__sql",
        rawInput: { query: "SELECT COUNT(*) FROM pages" },
      },
    });
  });
  await flush();

  const sqlRow = document.querySelector('[data-work-row="sql"]');
  assert.ok(sqlRow !== null);
  assert.match(sqlRow.textContent, /SQL #1/);
  assert.match(sqlRow.textContent, /Running · \d+s/);
  assert.ok(document.querySelector('[data-live-activity="true"]') === null);
});

test("HarnessPicker identifies and renders Claude, Codex, Antigravity, Pi and fallback icons", async (t) => {
  const harnesses = [
    { id: "claude", displayName: "Claude Code", available: true, isClaude: true, detail: "Ready" },
    { id: "codex", displayName: "Codex", available: true, isClaude: false, detail: "Ready" },
    { id: "antigravity", displayName: "Antigravity", available: true, isClaude: false, detail: "Ready" },
    { id: "custom", displayName: "Local ACP", available: true, isClaude: false, detail: "Ready" },
  ];
  const { harnessBrand } = loader({})("@/features/agent/harness-picker");
  assert.equal(harnessBrand(harnesses[0]), "claude");
  assert.equal(harnessBrand(harnesses[1]), "codex");
  assert.equal(harnessBrand(harnesses[2]), "antigravity");
  assert.equal(harnessBrand(harnesses[3]), "generic");
  assert.equal(harnessBrand({ id: "pi", displayName: "Pi", isClaude: false }), "pi");
  assert.equal(harnessBrand({ id: "override", displayName: "pipeline", isClaude: false }), "generic");

  const ui = await mountAgentWorkspace(t, { mockAgent: createMockAgentBridge(harnesses) });
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const trigger = document.querySelector('[data-harness-picker]');
  assert.ok(trigger !== null);
  assert.ok(trigger.querySelector('[data-harness-icon="claude"]') !== null);

  await act(async () => {
    trigger.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true, button: 0 }));
    trigger.click();
  });
  await flush();

  const menuItems = [...document.querySelectorAll('[role="menuitem"]')];
  const shown = menuItems.map((item) => item.querySelector("[data-harness-icon]")?.dataset.harnessIcon).filter(Boolean);
  assert.deepEqual(shown, ["claude", "codex", "antigravity", "generic"]);
});

function createMemoryStorage() {
  const data = new Map();
  return {
    getItem(key) {
      return data.has(key) ? data.get(key) : null;
    },
    setItem(key, value) {
      data.set(key, String(value));
    },
    removeItem(key) {
      data.delete(key);
    },
    clear() {
      data.clear();
    },
  };
}

function makeCrawlStatus(overrides = {}) {
  return {
    site: "books.toscrape.com",
    name: "k9f2a1",
    pattern: "books.toscrape.com/*",
    from: null,
    limit: 50,
    began: "2026-12-22T10:00:00Z",
    state: "collecting",
    ended: null,
    updated: "2026-12-22T10:00:10Z",
    last_known: false, ready_last_known: false, reason: null,
    captures: 12,
    ready_captures: 10,
    places: 10, redirects: 2, flagged: 0, moved: null, lost: false,
    text: "still collecting",
    ...overrides,
  };
}

test("watched crawl waits for indexing, wakes agent once on finish, and shows 2x2 loading tiles while active", async (t) => {
  let currentStatus = makeCrawlStatus({
    state: "collecting",
    captures: 12,
    ready_captures: 10,
  });

  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15 },
    controlImpl: {
      crawlStatus: async () => currentStatus,
    },
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Find sci-fi books under £20");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "crawl-watch-1",
        name: "mcp__owc__crawl",
        status: "completed",
        rawInput: { crawls: [{ pattern: "books.toscrape.com/*", limit: 50 }] },
        outputText: JSON.stringify({
          crawls: [{ pattern: "books.toscrape.com/*", limit: 50, state: "accepted", crawl: "books.toscrape.com/k9f2a1", message: "Crawl accepted." }],
        }),
      },
    });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  const island = document.querySelector('aside[data-outputs-island="true"]');
  assert.ok(island !== null);
  assert.ok(island.querySelector('[data-loading-tiles="true"]') !== null);
  const eyeBtn = island.querySelector('button[aria-label="Resume when done for books.toscrape.com/k9f2a1"]');
  assert.ok(eyeBtn !== null);
  assert.equal(eyeBtn.getAttribute("aria-pressed"), "true");
  assert.match(eyeBtn.title, /ready to query or indexing stalls for 30 seconds/);
  assert.match(island.textContent, /12 collected, 10 ready/);
  assert.doesNotMatch(island.textContent, /Collecting|to query/);
  assert.equal(ui.mockAgent.calls.prompt.length, 1);

  currentStatus = makeCrawlStatus({ state: "finished", captures: 20, ready_captures: 18 });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 45));
  });
  await flush();
  assert.equal(ui.mockAgent.calls.prompt.length, 1);

  currentStatus = makeCrawlStatus({ state: "finished", captures: 20, ready_captures: 20 });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].prompt, "");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts.length, 1);
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].kind, "crawlWakeup");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].crawlKey, "books.toscrape.com/k9f2a1");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].outcome, "finished");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].readyCaptures, 20);
  assert.ok(document.querySelector('[data-crawl-wakeup="books.toscrape.com/k9f2a1"]') !== null);
  assert.ok(island.querySelector('button[aria-label*="Resume when done for"]') === null);

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  await flush();
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
});

test("an unwatched crawl refreshes only on the open Agent screen and a watched one queues a wake during a turn", async (t) => {
  let unwatchedCalls = 0;
  const states = {
    "site.one/c1": makeCrawlStatus({ site: "site.one", name: "c1", state: "collecting" }),
    "site.two/c2": makeCrawlStatus({ site: "site.two", name: "c2", state: "collecting" }),
  };

  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15 },
    controlImpl: {
      crawlStatus: async (_scope, key) => {
        if (key === "site.one/c1") unwatchedCalls += 1;
        return states[key];
      },
    },
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Start two crawls");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "crawl-off",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "site.one/c1" }] }),
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "crawl-busy",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "site.two/c2" }] }),
      },
    });
  });
  await flush();

  const island = document.querySelector('aside[data-outputs-island="true"]');
  const eyeOffTarget = island.querySelector('button[aria-label="Resume when done for site.one/c1"]');
  assert.ok(eyeOffTarget !== null);
  await act(async () => {
    eyeOffTarget.click();
  });
  await flush();

  const reEnableBtn = island.querySelector(
    'button[aria-label="Resume when done for site.one/c1"]',
  );
  assert.ok(reEnableBtn !== null);
  assert.equal(reEnableBtn.getAttribute("aria-pressed"), "false");

  const pause = async () => {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 75));
    });
    await flush();
  };
  const visible = unwatchedCalls;
  await pause();
  assert.ok(unwatchedCalls > visible);
  await act(async () => ui.getResearch().setResearchView("browse", agentTabId));
  const elsewhere = unwatchedCalls;
  await pause();
  assert.ok(unwatchedCalls === elsewhere);
  await act(async () => ui.getResearch().setResearchView("agent", agentTabId));
  await flush();
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
  const hidden = unwatchedCalls;
  await pause();
  assert.ok(unwatchedCalls === hidden);
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });

  states["site.one/c1"] = makeCrawlStatus({
    site: "site.one",
    name: "c1",
    state: "finished",
    captures: 5,
    ready_captures: 5,
  });
  states["site.two/c2"] = makeCrawlStatus({
    site: "site.two",
    name: "c2",
    state: "limit_reached",
    captures: 50,
    ready_captures: 50,
  });

  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  assert.match(ui.text(), /Queued:/);
  assert.match(ui.text(), /site\.two\/c2/);

  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].prompt, "");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].kind, "crawlWakeup");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].crawlKey, "site.two/c2");
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].outcome, "limitReached");
  assert.ok(document.querySelector('[data-crawl-wakeup="site.one/c1"]') === null);
  assert.ok(document.querySelector('[data-crawl-wakeup="site.two/c2"]') !== null);
});

test("a crawl the agent saw finished in status does not wake it, and any other finished crawl does", async (t) => {
  const keys = ["site.one/seen-late", "site.two/seen-early", "site.three/collecting", "site.four/indexing"];
  const states = Object.fromEntries(keys.map((key) => [key, makeCrawlStatus()]));
  const finished = makeCrawlStatus({ state: "finished", captures: 5, ready_captures: 5 });

  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15, stallTimeoutMs: 2000 },
    controlImpl: { crawlStatus: async (_scope, key) => states[key] },
  });
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const tabId = ui.getResearch().active.id;
  await act(async () => {
    ui.setInputValue(document.querySelector('textarea[aria-label="Ask Agent"]'), "Start four crawls");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;
  const emit = (event) => ui.mockAgent.emit({ sessionId, tabId, event });
  const settle = async () => {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    await flush();
  };
  const queuedKeys = () =>
    ui.getResearch().active.agent.queuedPrompts.map((entry) => entry.crawlWakeup.crawlKey);

  await act(async () => {
    for (const key of keys) {
      emit({
        type: "toolCallUpdate",
        id: `crawl-${key}`,
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: key }] }),
      });
    }
  });
  await flush();

  states[keys[0]] = finished;
  states[keys[2]] = finished;
  states[keys[3]] = finished;
  await settle();
  assert.deepEqual(queuedKeys().sort(), [keys[0], keys[2], keys[3]].sort());

  await act(async () => {
    emit({ type: "toolCall", id: "status-seen", name: "mcp__owc__status", rawInput: {} });
    emit({
      type: "toolCallUpdate",
      id: "status-seen",
      status: "completed",
      outputText: JSON.stringify({
        crawls: [
          { key: keys[0], ...finished },
          { key: keys[1], ...finished, state: "limit_reached" },
          { key: keys[2], ...finished, state: "collecting" },
          { key: keys[3], ...finished, ready_captures: 3 },
        ],
      }),
    });
  });
  await flush();
  assert.deepEqual(queuedKeys().sort(), [keys[2], keys[3]].sort());

  for (let turn = 0; turn < 3; turn += 1) {
    await act(async () => {
      emit({ type: "turnDone", stopReason: "end_turn" });
    });
    await flush();
  }
  states[keys[1]] = finished;
  await settle();

  const crawlCards = ui.getResearch().active.agent.items.filter((item) => item.kind === "crawl-status");
  assert.deepEqual(crawlCards.map((item) => item.state), ["finished", "finished", "finished", "finished"]);
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  const woken = ui.mockAgent.calls.prompt[1].contexts.map((context) => context.crawlKey);
  assert.deepEqual(woken.sort(), [keys[2], keys[3]].sort());
});

test("the agent wakes once, after its last watched crawl ends, and queued messages do not wait for crawls", async (t) => {
  const keys = ["site.one/first", "site.two/second", "site.three/slow"];
  const states = Object.fromEntries(keys.map((key) => [key, makeCrawlStatus()]));
  const finished = makeCrawlStatus({ state: "finished", captures: 5, ready_captures: 5 });
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15, stallTimeoutMs: 2000 },
    controlImpl: { crawlStatus: async (_scope, key) => states[key] },
  });
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const tabId = ui.getResearch().active.id;
  const textarea = () => document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea(), "Start three crawls");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;
  const prompts = ui.mockAgent.calls.prompt;
  const emit = async (...events) => {
    await act(async () => {
      for (const event of events) ui.mockAgent.emit({ sessionId, tabId, event });
    });
    await flush();
  };
  const finish = async (key) => {
    states[key] = finished;
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    await flush();
  };

  await emit(
    ...keys.map((key) => ({
      type: "toolCallUpdate",
      id: `crawl-${key}`,
      name: "mcp__owc__crawl",
      status: "completed",
      outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: key }] }),
    })),
  );
  await finish(keys[0]);
  await act(async () => {
    ui.getResearch().enqueueAgentPrompt(tabId, "Meanwhile, count the pages");
  });
  await emit({ type: "turnDone", stopReason: "end_turn" });
  assert.equal(prompts.length, 2);
  assert.equal(prompts[1].prompt, "Meanwhile, count the pages");
  await emit({ type: "turnDone", stopReason: "end_turn" });

  await finish(keys[1]);
  assert.equal(prompts.length, 2);

  await finish(keys[2]);
  assert.equal(prompts.length, 3);
  assert.deepEqual(prompts[2].contexts.map((context) => context.crawlKey), keys);
  assert.equal(document.querySelectorAll("[data-crawl-wakeup]").length, 1);
  assert.match(document.querySelector("[data-crawl-wakeup]").textContent, /3 crawls ended · 15 collected · 15 ready to query/);
  assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 0);

  await emit({ type: "turnDone", stopReason: "end_turn" });
  assert.equal(prompts.length, 3);
});

test("one approval covers a list of crawls, which share a card, an outputs entry and a wake-up", async (t) => {
  const patterns = Array.from({ length: 7 }, (_, index) => `https://site-${index % 2}.example/page-${index}`);
  const crawls = patterns.map((pattern) => ({ pattern, limit: 1 }));
  const keys = patterns.map((_, index) => (index === 6 ? null : `site-${index % 2}.example/c${index}`));
  const collecting = makeCrawlStatus({ limit: 1, places: 0, captures: 0, ready_captures: 0 });
  const ended = makeCrawlStatus({ state: "limit_reached", limit: 1, places: 1, captures: 1, ready_captures: 1 });
  const states = Object.fromEntries(keys.filter(Boolean).map((key) => [key, collecting]));
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15, stallTimeoutMs: 2000 },
    controlImpl: { crawlStatus: async (_scope, key) => states[key] },
  });
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();
  const tabId = ui.getResearch().active.id;
  await act(async () => {
    ui.setInputValue(document.querySelector('textarea[aria-label="Ask Agent"]'), "Compare seven pages");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;
  const emit = async (event) => {
    await act(async () => {
      ui.mockAgent.emit({ sessionId, tabId, event });
    });
    await flush();
  };
  const settle = async () => {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    await flush();
  };
  const shown = (section) => patterns.filter((pattern) => section.textContent.includes(pattern.replace("https://", "")));

  await emit({ type: "permissionRequest", requestId: "list", toolName: "mcp__owc__crawl", rawInput: { crawls } });
  const approval = document.querySelector('section[aria-label="Crawl approval"]');
  assert.match(approval.textContent, /Approve 7 crawls/);
  assert.match(approval.textContent, /Up to 7 pages on 2 hosts/);
  assert.doesNotMatch(approval.textContent, /robots\.txt/);
  assert.equal(shown(approval).length, 5);
  await ui.click("See 2 more");
  assert.equal(shown(approval).length, 7);
  await ui.click("Approve & start 7 crawls");
  assert.deepEqual(ui.mockAgent.calls.respondPermission, [{ sessionId, requestId: "list", allow: true }]);

  const outputText = JSON.stringify({
    crawls: crawls.map((crawl, index) =>
      keys[index]
        ? { ...crawl, state: "accepted", crawl: keys[index] }
        : { ...crawl, state: "failed", error: "that address is private" },
    ),
  });
  await emit({ type: "toolCallUpdate", id: "list-call", name: "mcp__owc__crawl", status: "completed", outputText });
  assert.ok(!document.querySelector('section[aria-label="Crawl approval"]'));
  const card = document.querySelector('section[aria-label="7 crawls"]');
  assert.match(card.textContent, /Approved/);
  assert.match(card.textContent, /1 of 7 ended/);
  const firstLine = card.querySelector("li").textContent;
  assert.match(firstLine, /page-6/);
  assert.match(firstLine, /Could not start/);
  assert.match(firstLine, /that address is private/);

  const island = document.querySelector('aside[data-outputs-island="true"]');
  assert.match(island.textContent, /7 crawls on 2 hosts/);
  assert.doesNotMatch(island.textContent, /site-0\.example\/c0/);
  await act(async () => {
    island.querySelector('button[aria-label="Show 7 crawls on 2 hosts"]').click();
  });
  assert.match(island.textContent, /site-0\.example\/c0/);

  await ui.click("Resume when all are done");
  await emit({ type: "toolCallUpdate", id: "list-call", name: "mcp__owc__crawl", status: "completed", outputText });
  assert.ok(ui.getResearch().active.agent.items.every((item) => item.watch !== "watching"));
  await ui.click("Resume when all are done");

  await emit({ type: "turnDone", stopReason: "end_turn" });
  for (const key of keys.slice(0, 5)) states[key] = ended;
  await settle();
  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  states[keys[5]] = makeCrawlStatus({ state: "gone", limit: 1, places: 0, captures: 0, ready_captures: 0 });
  await settle();
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].contexts.length, 6);
  assert.match(card.textContent, /5 collected · 5 ready to query · 1 could not start/);
  assert.match(card.querySelector("li").textContent, /page-5.*Gone/);
});

test("a crawl request with no readable address cannot be approved, and a refused list shows why", async (t) => {
  const ui = await mountAgentWorkspace(t);
  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();
  const tabId = ui.getResearch().active.id;
  await act(async () => {
    ui.setInputValue(document.querySelector('textarea[aria-label="Ask Agent"]'), "Crawl");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;
  const emit = async (event) => {
    await act(async () => {
      ui.mockAgent.emit({ sessionId, tabId, event });
    });
    await flush();
  };
  for (const [requestId, rawInput] of [
    ["none", null],
    ["blank", { crawls: [{ pattern: "a.example/", limit: 1 }, { limit: 1 }] }],
  ]) {
    await emit({ type: "permissionRequest", requestId, toolName: "mcp__owc__crawl", rawInput });
  }
  const sections = [...document.querySelectorAll('section[aria-label="Crawl approval"]')];
  assert.equal(sections.length, 2);
  for (const section of sections) {
    assert.match(section.textContent, /did not say what to crawl/);
    assert.ok(![...section.querySelectorAll("button")].some((button) => button.textContent.startsWith("Approve")));
  }

  await emit({
    type: "toolCallUpdate",
    id: "too-many",
    name: "mcp__owc__crawl",
    status: "failed",
    rawInput: { crawls: Array.from({ length: 21 }, () => ({ pattern: "a.example/", limit: 1 })) },
    outputText: "Ask for 1 to 20 crawls in one call, not 21. No crawl was started.",
  });
  assert.equal(document.querySelectorAll('section[aria-label="Crawl failed"]').length, 1);
  assert.match(ui.text(), /not 21\. No crawl was started/);
});

async function waitingAgent(t, initial) {
  let status = initial;
  const watch = { pollMs: 15, stallTimeoutMs: 60 };
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: watch,
    controlImpl: {
      crawlStatus: async () => {
        if (status instanceof Error) throw status;
        return status;
      },
    },
  });
  await act(async () => ui.getResearch().openAgent({ draft: "Collect books", send: true }));
  await flush();
  const { sessionId, tabId } = ui.mockAgent.calls.startSession[0];
  const emit = async (event) => {
    await act(async () => ui.mockAgent.emit({ sessionId, tabId, event }));
    await flush();
  };
  const accepted = {
    type: "toolCallUpdate",
    id: "books",
    name: "mcp__owc__crawl",
    status: "completed",
    outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "books.toscrape.com/k9f2a1" }] }),
  };
  const update = async (next = status) => {
    status = next;
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 90));
    });
    await flush();
  };
  await emit(accepted);
  return { ui, emit, accepted, update, watch, prompts: ui.mockAgent.calls.prompt };
}

test("two crawls settling together wake the Agent for one turn", async (t) => {
  const { ui, emit, accepted, prompts } = await waitingAgent(t, makeCrawlStatus());
  await emit({
    ...accepted,
    id: "other",
    outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "other.test/second" }] }),
  });
  const done = { type: "turnDone", stopReason: "end_turn" };
  const { sessionId, tabId } = ui.mockAgent.calls.startSession[0];
  await act(async () => {
    ui.queryClient.setQueriesData(
      { queryKey: ["agent-crawl-status"] },
      makeCrawlStatus({ state: "finished", ready_captures: 12 }),
    );
    ui.mockAgent.emit({ sessionId, tabId, event: done });
  });
  await flush();
  const agent = () => ui.getResearch().active.agent;
  const turns = () => agent().items.filter((item) => item.kind === "crawl-wakeup");
  assert.equal(prompts.length, 2);
  assert.equal(agent().queuedPrompts.length, 0);
  assert.equal(turns().length, 1);
  assert.deepEqual([...turns()[0].crawlKeys].sort(), ["books.toscrape.com/k9f2a1", "other.test/second"]);
  assert.ok(turns()[0].endedAt === null);
  await emit(done);
  assert.ok(turns()[0].endedAt !== null);
  assert.equal(prompts.length, 2);
});

test("a queued stall is replaced when the Agent waits again and the crawl becomes ready", async (t) => {
  const { ui, emit, update, prompts } = await waitingAgent(t, makeCrawlStatus({ state: "finished" }));
  const queued = () => ui.getResearch().active.agent.queuedPrompts.map((entry) => entry.crawlWakeup.context);
  await update();
  assert.deepEqual(queued().map((context) => context.stalledIndexing), [true]);
  await ui.click("Resume when done");
  await update(makeCrawlStatus({ state: "finished", ready_captures: 12 }));
  assert.deepEqual(queued().map((context) => [context.stalledIndexing, context.readyCaptures]), [[false, 12]]);
  await emit({ type: "turnDone", stopReason: "end_turn" });
  assert.equal(prompts.length, 2);
  assert.equal(prompts[1].contexts.length, 1);
});

test("one line for several crawls says which are gone or lost their status and marks last known counts", () => {
  const { formatCrawlWakeupsSummary } = loader({})("@/features/agent/crawl-watch");
  const wakeup = (outcome, captures, readyCaptures, readyLastKnown = true) => ({ outcome, captures, readyCaptures, readyLastKnown });
  assert.equal(
    formatCrawlWakeupsSummary([wakeup("finished", 5, 5, false), wakeup("gone", 4, 3), wakeup("statusLost")]),
    "1 crawl ended · 1 crawl gone · 1 crawl with status lost · 9 collected (last known) · 8 ready to query (last known)",
  );
  assert.equal(formatCrawlWakeupsSummary([wakeup("leftList"), wakeup("leftList")]), "2 crawls ended");
});

test("a gone crawl wakes the Agent once with its last known counts", async (t) => {
  const { emit, update, prompts, ui } = await waitingAgent(t, makeCrawlStatus());
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update(makeCrawlStatus({ state: "waiting", last_known: true, ready_last_known: true }));
  assert.ok(prompts.length === 1);
  await update(makeCrawlStatus({ state: "gone", last_known: true, ready_last_known: true }));
  assert.ok(prompts.length === 2);
  const context = prompts[1].contexts[0];
  assert.ok(context.outcome === "gone");
  assert.ok(context.captures === 12 && context.readyCaptures === 10 && context.readyLastKnown);
  assert.match(ui.text(), /No computer has this crawl any more.*12 collected \(last known\).*10 ready to query \(last known\)/i);
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update();
  assert.ok(prompts.length === 2);
});

test("a damaged list wakes the Agent once without claiming the crawl finished", async (t) => {
  const { emit, update, prompts, ui } = await waitingAgent(t, makeCrawlStatus());
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update("statusLost");
  assert.ok(prompts.length === 2);
  const context = prompts[1].contexts[0];
  assert.ok(context.outcome === "statusLost");
  assert.ok(context.captures === 12 && context.readyCaptures === 10 && context.readyLastKnown);
  assert.match(ui.text(), /status was lost.*12 collected \(last known\).*10 ready to query \(last known\)/i);
  assert.doesNotMatch(ui.text(), /finished and left the crawl list/i);
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update();
  assert.ok(prompts.length === 2);
});

test("a crawl leaving the list wakes the Agent with its last counts but a lost connection does not", async (t) => {
  const { emit, update, prompts, ui } = await waitingAgent(t, makeCrawlStatus());
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update(new Error("peer unreachable"));
  assert.equal(prompts.length, 1);
  await update(null);
  assert.equal(prompts.length, 2);
  const context = prompts[1].contexts[0];
  assert.equal(context.outcome, "leftList");
  assert.equal(context.captures, 12);
  assert.equal(context.readyCaptures, 10);
  assert.equal(context.readyLastKnown, true);
  assert.match(ui.text(), /finished and left the crawl list.*12 collected \(last known\).*10 ready to query \(last known\)/i);
});

for (const event of [
  { type: "turnDone", stopReason: "cancelled" },
  { type: "turnError", message: "turn failed" },
  { type: "closed" },
]) {
  test(`a queued crawl wake after ${event.stopReason ?? event.type}`, async (t) => {
    const { emit, update, prompts, ui } = await waitingAgent(t, makeCrawlStatus());
    await update(makeCrawlStatus({ state: "finished", ready_captures: 12 }));
    assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 1);
    await emit(event);
    assert.equal(ui.getResearch().active.agent.queuedPrompts.length, 0);
    assert.equal(prompts.length, event.type === "closed" ? 1 : 2);
    if (event.type !== "closed") assert.equal(prompts[1].contexts[0].kind, "crawlWakeup");
  });
}

test("turning Resume when done back on after a stall starts one more wait", async (t) => {
  const { ui, emit, update, watch, prompts } = await waitingAgent(t, makeCrawlStatus({ state: "finished" }));
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update();
  assert.equal(prompts.length, 2);
  await emit({ type: "turnDone", stopReason: "end_turn" });
  watch.stallTimeoutMs = 60_000;
  await ui.click("Resume when done");
  await update(makeCrawlStatus({ state: "finished", ready_captures: 12 }));
  assert.equal(prompts.length, 3);
  assert.equal(prompts[2].contexts[0].stalledIndexing, false);
  assert.ok(ui.findButton("Resume when done") === null);
});

test("a repeated completion after a stall and a later ready count cannot wake the Agent twice", async (t) => {
  const { emit, update, accepted, prompts } = await waitingAgent(t, makeCrawlStatus({ state: "finished" }));
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update();
  assert.equal(prompts.length, 2);
  await emit({ type: "turnDone", stopReason: "end_turn" });
  await update(makeCrawlStatus({ state: "finished", ready_captures: 12 }));
  await emit(accepted);
  await update();
  assert.equal(prompts.length, 2);
});

for (const lastKnown of [false, true]) {
  test(`stalled indexing after end note wakes agent with partial-indexing note (last known ${lastKnown})`, async (t) => {
    const ui = await mountAgentWorkspace(t, {
      crawlWatchOptions: { pollMs: 15, stallTimeoutMs: 40 },
      controlImpl: {
        crawlStatus: async () =>
          makeCrawlStatus({
            state: "limit_reached",
            captures: 50,
            ready_captures: 47,
            ready_last_known: lastKnown,
          }),
      },
    });

    await act(async () => {
      ui.getResearch().openAgent();
    });
    await flush();

    const agentTabId = ui.getResearch().active.id;
    const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
    await act(async () => {
      ui.setInputValue(textarea, "Crawl books");
    });
    await ui.click("Send");
    const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

    await act(async () => {
      ui.mockAgent.emit({
        sessionId,
        tabId: agentTabId,
        event: {
          type: "toolCallUpdate",
          id: "crawl-stall",
          name: "mcp__owc__crawl",
          status: "completed",
          outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "books.toscrape.com/k9f2a1" }] }),
        },
      });
      ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
    });
    await flush();

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 90));
    });
    await flush();

    assert.equal(ui.mockAgent.calls.prompt.length, 2);
    assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].kind, "crawlWakeup");
    assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].readyCaptures, 47);
    assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].readyLastKnown, lastKnown);
    assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].stalledIndexing, true);
  });
}

test("equal last known counts wait for confirmation before the stall timeout", async (t) => {
  let status = makeCrawlStatus({ state: "limit_reached", captures: 50, ready_captures: 50, ready_last_known: true });
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15 },
    controlImpl: {
      crawlStatus: async () => status,
    },
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Crawl books");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "crawl-stall",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "books.toscrape.com/k9f2a1" }] }),
      },
    });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 90));
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  assert.match(ui.text(), /ready to query \(last known\)/);
  status = { ...status, ready_last_known: false };
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });
  await flush();
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].kind, "crawlWakeup");
});

test("a hidden window wakes the waiting Agent once while another research is open", async (t) => {
  let crawlStatus = makeCrawlStatus({ state: "collecting", captures: 4, ready_captures: 2 });
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15 },
    controlImpl: {
      crawlStatus: async () => crawlStatus,
    },
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Watch crawl in background");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "bg-crawl",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "books.toscrape.com/k9f2a1" }] }),
      },
    });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
    ui.getResearch().newResearch({ view: "browse" });
  });
  await flush();
  assert.ok(ui.getResearch().active.id !== agentTabId);
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
  assert.ok(!require("@tanstack/react-query").focusManager.isFocused());
  crawlStatus = makeCrawlStatus({ state: "finished", captures: 10, ready_captures: 10 });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
  await flush();
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  assert.equal(ui.mockAgent.calls.prompt[1].contexts[0].crawlKey, "books.toscrape.com/k9f2a1");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });
  assert.equal(ui.mockAgent.calls.prompt.length, 2);
});

test("inactive Agent tab shows watching dot while crawl runs and green dot when wake-up finishes, clearing on focus", async (t) => {
  let crawlStatus = makeCrawlStatus({ state: "collecting", captures: 4, ready_captures: 2 });
  const ui = await mountAgentWorkspace(t, {
    crawlWatchOptions: { pollMs: 15 },
    controlImpl: {
      crawlStatus: async () => crawlStatus,
    },
  });

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Watch crawl in background");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "bg-crawl",
        name: "mcp__owc__crawl",
        status: "completed",
        outputText: JSON.stringify({ crawls: [{ state: "accepted", crawl: "books.toscrape.com/k9f2a1" }] }),
      },
    });
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
    ui.getResearch().setResearchView("browse", agentTabId);
  });
  await flush();

  const agentViewBtn = ui.findButton("Agent");
  assert.ok(agentViewBtn !== null);
  assert.ok(agentViewBtn.querySelector('[aria-label="Watching crawl"]') !== null);

  crawlStatus = makeCrawlStatus({ state: "finished", captures: 10, ready_captures: 10 });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });
  await flush();

  assert.equal(ui.mockAgent.calls.prompt.length, 2);
  await act(async () => {
    ui.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
  });
  await flush();

  assert.ok(agentViewBtn.querySelector('[aria-label="Crawl continuation finished"]') !== null);

  await act(async () => {
    ui.getResearch().setResearchView("agent", agentTabId);
  });
  await flush();
  assert.ok(agentViewBtn.querySelector('[aria-label="Crawl continuation finished"]') === null);
});

test("OutputsIsland folds extra SQL queries behind See more and HarnessPicker remembers last selection across restarts", async (t) => {
  const storage = createMemoryStorage();
  const harnesses = [
    { id: "claude", displayName: "Claude Code", available: true, isClaude: true, detail: "Ready" },
    { id: "codex", displayName: "Codex", available: true, isClaude: false, detail: "Ready" },
  ];

  await t.test("folds extra SQL queries and persists chosen harness", async (st) => {
    const ui1 = await mountAgentWorkspace(st, {
      mockAgent: createMockAgentBridge(harnesses),
      storage,
    });

    await act(async () => {
      ui1.getResearch().openAgent();
    });
    await flush();

    const pickerBtn = document.querySelector('[data-harness-picker]');
    assert.ok(pickerBtn !== null);
    assert.match(pickerBtn.textContent, /Claude Code/);

    await act(async () => {
      pickerBtn.click();
    });
    await flush();
    const codexItem = [...document.querySelectorAll('[role="menuitem"]')].find((el) =>
      el.textContent.includes("Codex"),
    );
    assert.ok(codexItem);
    await act(async () => {
      codexItem.click();
    });
    await flush();

    assert.equal(storage.getItem("owc:agent:last-harness"), "codex");

    const agentTabId = ui1.getResearch().active.id;
    const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
    await act(async () => {
      ui1.setInputValue(textarea, "Run four queries");
    });
    await ui1.click("Send");
    const sessionId = ui1.mockAgent.calls.startSession[0].sessionId;
    assert.equal(ui1.mockAgent.calls.startSession[0].harnessOverride, "codex");

    await act(async () => {
      for (let i = 1; i <= 4; i += 1) {
        ui1.mockAgent.emit({
          sessionId,
          tabId: agentTabId,
          event: {
            type: "toolCallUpdate",
            id: `sql-${i}`,
            name: "mcp__owc__sql",
            status: "completed",
            rawInput: { query: `SELECT ${i} FROM pages` },
            outputText: JSON.stringify({ total_rows: i, returned_rows: i }),
          },
        });
      }
      ui1.mockAgent.emit({ sessionId, tabId: agentTabId, event: { type: "turnDone", stopReason: "end_turn" } });
    });
    await flush();

    const island = document.querySelector('aside[data-outputs-island="true"]');
    assert.ok(island !== null);
    assert.match(island.textContent, /SQL #4/);
    assert.match(island.textContent, /SQL #3/);
    assert.doesNotMatch(island.textContent, /SQL #2/);
    const moreBtn = [...island.querySelectorAll("button")].find((btn) =>
      btn.textContent.includes("2 more SQL queries"),
    );
    assert.ok(moreBtn);
    await act(async () => {
      moreBtn.click();
    });
    await flush();
    assert.match(island.textContent, /SQL #2/);
    assert.match(island.textContent, /SQL #1/);
    assert.match(island.textContent, /Show fewer/);
  });

  await t.test("restores remembered harness on next GUI launch", async (st) => {
    const ui2 = await mountAgentWorkspace(st, {
      mockAgent: createMockAgentBridge(harnesses),
      storage,
    });
    await act(async () => {
      ui2.getResearch().openAgent();
    });
    await flush();

    const restoredPicker = document.querySelector('[data-harness-picker]');
    assert.ok(restoredPicker !== null);
    assert.match(restoredPicker.textContent, /Codex/);
    const textarea2 = document.querySelector('textarea[aria-label="Ask Agent"]');
    await act(async () => {
      ui2.setInputValue(textarea2, "Hello again");
    });
    await ui2.click("Send");
    assert.equal(ui2.mockAgent.calls.startSession[0].harnessOverride, "codex");
  });
});

test("agent state handles save_view and delete_view permission requests, approvals and tool summaries", () => {
  const agentState = loader({ "@/lib/control": { control: {} } })("@/features/agent/state");
  const {
    createAgentTab,
    startAgentTurn,
    applyAgentEvent,
    hasPendingApproval,
    updateAgentPermissionState,
    isSaveViewTool,
    isDeleteViewTool,
    isViewMutationTool,
  } = agentState;

  assert.equal(isSaveViewTool("mcp__owc__save_view"), true);
  assert.equal(isSaveViewTool("save_view"), true);
  assert.equal(isDeleteViewTool("mcp__owc__delete_view"), true);
  assert.equal(isDeleteViewTool("delete_view"), true);
  assert.equal(isViewMutationTool("mcp__owc__save_view"), true);
  assert.equal(isViewMutationTool("mcp__owc__delete_view"), true);
  assert.equal(isViewMutationTool("mcp__owc__crawl"), false);
  assert.equal(isViewMutationTool("mcp__owc__sql"), false);

  let tab = startAgentTurn(createAgentTab("tab-v"), "Save a view", [], true);
  tab = applyAgentEvent(tab, {
    type: "permissionRequest",
    requestId: "perm-save-1",
    toolName: "mcp__owc__save_view",
    rawInput: {
      name: "ok_pages",
      sql: "SELECT site, url FROM pages WHERE status = 200",
      description: "Latest HTTP 200 pages.",
      column_descriptions: { site: "Registrable site name" },
    },
  });

  assert.equal(hasPendingApproval(tab), true);
  const savePerm = tab.items.find((item) => item.kind === "view-approval");
  assert.ok(savePerm !== undefined);
  assert.equal(tab.items.some((item) => item.kind === "crawl-approval"), false);
  assert.equal(savePerm.action, "save");
  assert.equal(savePerm.name, "ok_pages");
  assert.equal(savePerm.sql, "SELECT site, url FROM pages WHERE status = 200");
  assert.equal(savePerm.description, "Latest HTTP 200 pages.");
  assert.deepEqual(savePerm.columnDescriptions, { site: "Registrable site name" });
  assert.equal(savePerm.cascade, false);
  assert.equal(savePerm.decision, "pending");

  tab = updateAgentPermissionState(tab, "perm-save-1", "approved");
  assert.equal(hasPendingApproval(tab), false);
  assert.equal(tab.items.find((item) => item.kind === "view-approval").decision, "approved");

  tab = applyAgentEvent(tab, {
    type: "toolCall",
    id: "tc-save-1",
    name: "mcp__owc__save_view",
    rawInput: { name: "ok_pages" },
  });
  assert.equal(tab.items.find((item) => item.kind === "tool").summary, "Saving views.ok_pages…");

  tab = applyAgentEvent(tab, {
    type: "toolCallUpdate",
    id: "tc-save-1",
    name: "mcp__owc__save_view",
    status: "completed",
    outputText: JSON.stringify({ name: "ok_pages", qualified_name: "views.ok_pages" }),
  });
  assert.equal(tab.items.find((item) => item.kind === "tool").summary, "Saved views.ok_pages");

  tab = applyAgentEvent(tab, {
    type: "permissionRequest",
    requestId: "perm-del-1",
    toolName: "mcp__owc__delete_view",
    rawInput: { name: "views.ok_pages", cascade: true },
  });
  assert.equal(hasPendingApproval(tab), true);
  const delPerm = tab.items.find(
    (item) => item.kind === "view-approval" && item.requestId === "perm-del-1",
  );
  assert.ok(delPerm !== undefined);
  assert.equal(delPerm.action, "delete");
  assert.equal(delPerm.name, "ok_pages");
  assert.equal(delPerm.cascade, true);

  tab = updateAgentPermissionState(tab, "perm-del-1", "declined");
  assert.equal(hasPendingApproval(tab), false);
  assert.equal(
    tab.items.find((item) => item.kind === "view-approval" && item.requestId === "perm-del-1").decision,
    "declined",
  );
});

test("ViewApprovalCard renders save, replace and cascade delete with highlighted SQL, invalidates only views cache, and expires stale approvals across sessions", async (t) => {
  const ui = await mountAgentWorkspace(t);

  const invalidatedKeys = [];
  const originalInvalidate = ui.queryClient.invalidateQueries.bind(ui.queryClient);
  ui.queryClient.invalidateQueries = async (filters, options) => {
    if (filters?.queryKey) {
      invalidatedKeys.push(filters.queryKey);
    }
    return originalInvalidate(filters, options);
  };

  await act(async () => {
    ui.getResearch().openAgent();
  });
  await flush();

  const agentTabId = ui.getResearch().active.id;
  const textarea = document.querySelector('textarea[aria-label="Ask Agent"]');
  await act(async () => {
    ui.setInputValue(textarea, "Create a view for HTTP 200 pages");
  });
  await ui.click("Send");
  const sessionId = ui.mockAgent.calls.startSession[0].sessionId;

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-1",
        toolName: "mcp__owc__save_view",
        rawInput: {
          name: "ok_pages",
          sql: "SELECT site, url FROM pages WHERE status = 200",
          description: "Latest HTTP 200 pages across the fleet.",
          column_descriptions: {
            site: "Registrable site name",
            url: "Canonical page URL",
          },
        },
      },
    });
  });
  await flush();

  const saveCard = document.querySelector('section[aria-label="Save view approval for views.ok_pages"]');
  assert.ok(saveCard !== null);
  assert.match(saveCard.textContent, /Save views\.ok_pages/);
  assert.match(saveCard.textContent, /SELECT site, url FROM pages WHERE status = 200/);
  assert.match(saveCard.textContent, /Latest HTTP 200 pages across the fleet\./);
  assert.match(saveCard.textContent, /Registrable site name/);
  assert.match(ui.text(), /Waiting for view approval/);

  await ui.click("Approve & save");
  assert.deepEqual(ui.mockAgent.calls.respondPermission, [
    { sessionId, requestId: "perm-1", allow: true },
  ]);
  assert.match(saveCard.textContent, /Approved/);

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCall",
        id: "tc-view-save",
        name: "mcp__owc__save_view",
        rawInput: { name: "ok_pages" },
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "toolCallUpdate",
        id: "tc-view-save",
        name: "mcp__owc__save_view",
        status: "completed",
        outputText: JSON.stringify({ name: "ok_pages", qualified_name: "views.ok_pages" }),
      },
    });
  });
  await flush();

  assert.ok(invalidatedKeys.some((key) => Array.isArray(key) && key[0] === "views"));
  assert.equal(invalidatedKeys.some((key) => Array.isArray(key) && key[0] === "tables"), false);

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-view-del",
        toolName: "mcp__owc__delete_view",
        rawInput: {
          name: "ok_pages",
          cascade: true,
        },
      },
    });
  });
  await flush();

  const deleteCard = document.querySelector('section[aria-label="Delete view approval for views.ok_pages"]');
  assert.ok(deleteCard !== null);
  assert.match(deleteCard.textContent, /Delete views\.ok_pages & dependents/);
  assert.match(deleteCard.textContent, /Removes views\.ok_pages and any dependent views on all your computers\./);

  await ui.click("Decline");
  assert.deepEqual(ui.mockAgent.calls.respondPermission[1], {
    sessionId,
    requestId: "perm-view-del",
    allow: false,
  });
  assert.match(deleteCard.textContent, /Declined/);

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-cancel",
        toolName: "mcp__owc__save_view",
        rawInput: {
          name: "stale_view",
          sql: "SELECT site FROM pages",
          replace: true,
        },
      },
    });
  });
  await flush();

  const staleCard = document.querySelector('section[aria-label="Save view approval for views.stale_view"]');
  assert.ok(staleCard !== null);
  assert.match(staleCard.textContent, /Update views\.stale_view/);
  assert.match(staleCard.textContent, /Approve & update/);

  await ui.click("Stop");
  assert.match(staleCard.textContent, /Expired/);
  assert.equal(
    [...staleCard.querySelectorAll("button")].some((btn) => btn.textContent.includes("Approve")),
    false,
  );

  await act(async () => {
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-close",
        toolName: "mcp__owc__delete_view",
        rawInput: { name: "ok_pages", cascade: false },
      },
    });
    ui.mockAgent.emit({
      sessionId,
      tabId: agentTabId,
      event: { type: "closed" },
    });
  });
  await flush();

  await act(async () => {
    await ui.getResearch().respondAgentPermission(agentTabId, "perm-close", true, sessionId);
  });
  assert.equal(ui.mockAgent.calls.respondPermission.length, 2);

  await act(async () => {
    ui.setInputValue(document.querySelector('textarea[aria-label="Ask Agent"]'), "Start fresh session");
  });
  await ui.click("Send");
  const session2Id = ui.mockAgent.calls.startSession[1].sessionId;
  assert.notEqual(session2Id, sessionId);

  await act(async () => {
    ui.mockAgent.emit({
      sessionId: session2Id,
      tabId: agentTabId,
      event: {
        type: "permissionRequest",
        requestId: "perm-1",
        toolName: "mcp__owc__save_view",
        rawInput: {
          name: "second_session_view",
          sql: "SELECT url FROM pages LIMIT 5",
        },
      },
    });
  });
  await flush();

  const secondSessionCard = document.querySelector(
    'section[aria-label="Save view approval for views.second_session_view"]',
  );
  assert.ok(secondSessionCard !== null);
  assert.match(secondSessionCard.textContent, /Save views\.second_session_view/);

  await act(async () => {
    await ui.getResearch().respondAgentPermission(agentTabId, "perm-1", true, sessionId);
  });
  assert.equal(ui.mockAgent.calls.respondPermission.length, 2);

  await ui.click("Approve & save");
  assert.deepEqual(ui.mockAgent.calls.respondPermission[2], {
    sessionId: session2Id,
    requestId: "perm-1",
    allow: true,
  });
  assert.match(secondSessionCard.textContent, /Approved/);
});

test("stopping Agent or switching peer during startup closes late session and never sends prompt", async (t) => {
  const pendingStarts = [];
  const baseMock = createMockAgentBridge();
  const deferredBridge = {
    ...baseMock.bridge,
    startSession: (args) =>
      new Promise((resolve) => {
        const sessionId = `deferred-${pendingStarts.length + 1}`;
        baseMock.calls.startSession.push({ ...args, sessionId });
        pendingStarts.push(() => resolve(sessionId));
      }),
  };
  const mockAgent = { ...baseMock, bridge: deferredBridge };
  const ui = await mountAgentWorkspace(t, { mockAgent });

  await ui.click("Agent");
  const textarea = [...document.querySelectorAll('textarea[aria-label="Ask Agent"]')].find(
    (el) => !el.closest("[hidden]"),
  );
  assert.ok(textarea !== undefined);
  await act(async () => {
    ui.setInputValue(textarea, "Cancel me before ready");
  });
  await ui.click("Send");
  assert.equal(pendingStarts.length, 1);

  await ui.click("Stop");
  await act(async () => {
    pendingStarts[0]();
  });
  await flush();
  assert.deepEqual(mockAgent.calls.closeSession, ["deferred-1"]);
  assert.equal(mockAgent.calls.prompt.length, 0);

  await act(async () => {
    ui.setInputValue(textarea, "Switch peer before ready");
  });
  await ui.click("Send");
  assert.equal(pendingStarts.length, 2);

  await ui.rerenderScope({ generation: 2, networkId: "net-2" });
  await act(async () => {
    pendingStarts[1]();
  });
  await flush();
  assert.deepEqual(mockAgent.calls.closeSession, ["deferred-1", "deferred-2"]);
  assert.equal(mockAgent.calls.prompt.length, 0);
});

const BROKEN_SQL = "SELECT site, count(*) FROM pages";
const FIXED_SQL = "SELECT site, count(*) FROM pages GROUP BY site";

async function mountFailedSql(t, options = {}) {
  const ran = [];
  const ui = await mountAgentWorkspace(t, {
    ...options,
    controlImpl: {
      sql: async (sql) => {
        ran.push(sql);
        if (!sql.includes("GROUP BY")) throw new Error("pages.site must appear in the GROUP BY clause");
        return { columns: ["site"], rows: [["a.example"]], coverage: "1/1 indexers answered", elapsedMs: 1 };
      },
    },
  });
  const researchId = ui.getResearch().activeResearchId;
  await ui.click("SQL");
  await act(async () => ui.getResearch().setSqlText(researchId, BROKEN_SQL));
  await act(async () => ui.getResearch().runSql(researchId));
  await flush();
  const emit = async (event, attempt = ui.mockAgent.calls.startSqlFix.at(-1)) => {
    await act(async () => ui.mockAgent.emit({ sessionId: attempt.sessionId, tabId: attempt.tabId, event }));
    await flush();
  };
  const reply = async (sql, { ranSql = sql, status = "completed", output = { total_rows: 3 }, after = "" } = {}) => {
    await emit({ type: "textDelta", text: "Let me test that." });
    await emit({ type: "toolCall", id: "t1", name: "mcp__owc__sql", rawInput: { query: ranSql } });
    await emit({ type: "toolCallUpdate", id: "t1", status, outputText: JSON.stringify(output) });
    await emit({ type: "textDelta", text: `Group by \`site\`.\n\n\`\`\`sql\n${sql}\n\`\`\`${after}` });
    await emit({ type: "turnDone", stopReason: "end_turn" });
  };
  const panel = () => document.querySelector('section[aria-label="SQL fix"]');
  const sqlState = () => ui.getResearch().active.sql;
  const failure = () => [...document.querySelectorAll('[role="alert"]')].find((el) => el.textContent.includes("pages.site")) ?? null;
  return { ui, ran, researchId, emit, reply, panel, sqlState, failure };
}

test("the SQL editor takes focus each time the SQL view opens", async (t) => {
  const ui = await mountAgentWorkspace(t);
  const focused = () => document.activeElement.getAttribute("aria-label");
  assert.notEqual(focused(), "SQL editor");
  await ui.click("SQL");
  assert.equal(focused(), "SQL editor");
  await ui.click("Browse");
  await act(async () => document.activeElement.blur());
  await ui.click("SQL");
  assert.equal(focused(), "SQL editor");
  await act(async () => {
    document.activeElement.blur();
    ui.getResearch().openOperational("crawls");
  });
  assert.notEqual(focused(), "SQL editor");
  await act(async () => ui.getResearch().closeOperational());
  assert.equal(focused(), "SQL editor");
});

test("Fix SQL proposes checked SQL beside the editor and Apply keeps the draft in history", async (t) => {
  const { ui, ran, emit, reply, panel, sqlState, failure } = await mountFailedSql(t);
  assert.ok(!ui.findButton("Ask Agent"));

  await ui.click("Fix SQL");
  const [attempt] = ui.mockAgent.calls.startSqlFix;
  assert.equal(attempt.harnessOverride, "claude");
  const [sent] = ui.mockAgent.calls.sendSqlFix;
  assert.equal(sent.sessionId, attempt.sessionId);
  assert.equal(sent.sql, BROKEN_SQL);
  assert.match(sent.error, /GROUP BY/);
  await emit({ type: "textDelta", text: "someone else" }, { sessionId: "agent-9", tabId: "other" });
  assert.ok(document.querySelector('[aria-busy="true"]'));
  assert.ok(!ui.findButton("Fix SQL"));

  await reply(FIXED_SQL);
  assert.equal(ui.getResearch().active.view, "sql");
  assert.equal(ui.getResearch().active.agent.items.length, 0);
  assert.deepEqual(ui.mockAgent.calls.closeSession, [attempt.sessionId]);
  assert.match(panel().textContent, /Apply3 rows$/);
  assert.doesNotMatch(panel().textContent, /Let me test that/);
  assert.equal(panel().querySelector("del").textContent, `- ${BROKEN_SQL}`);
  assert.equal(panel().querySelector("ins").textContent, `+ ${FIXED_SQL}`);
  assert.equal(sqlState().sql, BROKEN_SQL);

  assert.equal(failure(), null);
  await ui.click("Apply");
  assert.equal(sqlState().sql, FIXED_SQL);
  assert.deepEqual(sqlState().history, [BROKEN_SQL]);
  assert.equal(sqlState().run.status, "idle");
  assert.ok(!ran.includes(FIXED_SQL));
  assert.equal(panel(), null);
});

test("a SQL fix says when it was not checked, when there is no fix, and cannot overwrite later edits", async (t) => {
  const { ui, researchId, emit, reply, panel, sqlState, failure } = await mountFailedSql(t);

  await ui.click("Fix SQL");
  await reply(FIXED_SQL, { ranSql: `${FIXED_SQL} LIMIT 1` });
  assert.match(panel().textContent, /Not checked/);
  await ui.click("Dismiss fix");
  assert.equal(panel(), null);

  await ui.click("Fix SQL");
  await reply(FIXED_SQL, { status: "failed" });
  assert.match(panel().textContent, /Not checked/);

  const edited = `${BROKEN_SQL} WHERE site = 'a.example'`;
  await act(async () => ui.getResearch().setSqlText(researchId, edited));
  assert.ok(!ui.findButton("Apply"));
  assert.ok(failure());
  assert.ok(!ui.findButton("Fix SQL"));
  assert.ok(!ui.findButton("Edit SQL"));
  await ui.click("Copy");
  assert.deepEqual(ui.copiedTexts, [FIXED_SQL]);
  await ui.click("Run");
  assert.equal(panel(), null);
  assert.ok(failure());

  await ui.click("Fix SQL");
  const retry = ui.mockAgent.calls.sendSqlFix.at(-1);
  assert.equal(retry.sql, edited);
  assert.match(retry.error, /GROUP BY/);
  await emit({ type: "textDelta", text: "That site is not captured yet." });
  await emit({ type: "turnDone", stopReason: "end_turn" });
  assert.match(ui.text(), /not captured yet/);
  assert.ok(!ui.findButton("Apply"));
  assert.equal(sqlState().sql, edited);
});

test("cancelling, a harness error or a peer switch ends the SQL fix session and keeps the SQL", async (t) => {
  const mockAgent = createMockAgentBridge();
  const { ui, emit, panel, sqlState } = await mountFailedSql(t, { mockAgent });
  const closed = mockAgent.calls.closeSession;

  await ui.click("Fix SQL");
  await emit({ type: "toolCall", id: "t1", name: "mcp__owc__sql", rawInput: { query: FIXED_SQL } });
  await ui.click("Cancel");
  assert.equal(panel(), null);
  assert.deepEqual(closed, ["agent-1"]);

  await ui.click("Fix SQL");
  await emit({ type: "turnError", message: "Sign in to Claude Code first." });
  assert.match(ui.text(), /Sign in to Claude Code first/);
  assert.deepEqual(closed, ["agent-1", "agent-2"]);

  const { startSqlFix } = mockAgent.bridge;
  let finishStart;
  mockAgent.bridge.startSqlFix = async (...args) => {
    await new Promise((resolve) => {
      finishStart = resolve;
    });
    return startSqlFix(...args);
  };
  await ui.click("Fix SQL");
  await ui.click("Cancel");
  await act(async () => finishStart());
  await flush();
  assert.deepEqual(closed, ["agent-1", "agent-2", "agent-3"]);
  assert.ok(mockAgent.calls.sendSqlFix.every((sent) => sent.sessionId !== "agent-3"));
  assert.equal(panel(), null);

  mockAgent.bridge.startSqlFix = startSqlFix;
  await ui.click("Fix SQL");
  assert.equal(sqlState().sql, BROKEN_SQL);
  await ui.rerenderScope({ generation: 2, networkId: "net-2" });
  assert.deepEqual(closed, ["agent-1", "agent-2", "agent-3", "agent-4"]);
  assert.equal(panel(), null);

  mockAgent.setHarnesses([]);
  ui.queryClient.clear();
  await act(async () => ui.getResearch().setSqlText(ui.getResearch().activeResearchId, BROKEN_SQL));
  await ui.click("Fix SQL");
  assert.equal(mockAgent.calls.startSqlFix.length, 4);
});

test("a SQL fix for a selection replaces only that range, and only while the editor is unchanged", () => {
  const load = loader({});
  const { applySqlFix, failedTarget, selectedTarget } = load("@/features/query/sql-fix-state");
  const editorSql = "SELECT 1;\nSELECT 1 FRM pages;\nSELECT 1";
  const from = editorSql.indexOf("\nSELECT 1 FRM");
  const target = selectedTarget(editorSql, { from, text: "\nSELECT 1 FRM pages" });
  const failed = (sql) => ({ status: "failed", id: 1, message: "no", sql });

  assert.equal(target.sql, "SELECT 1 FRM pages");
  assert.equal(applySqlFix(editorSql, target, "SELECT 2"), "SELECT 1;\nSELECT 2;\nSELECT 1");
  assert.equal(applySqlFix(`${editorSql} `, target, "SELECT 2"), null);
  assert.equal(failedTarget(editorSql, failed(target.sql), target), target);
  assert.equal(failedTarget(`${editorSql} `, failed(target.sql), target), null);
  assert.equal(failedTarget(editorSql, failed(editorSql), target).sql, editorSql);
});

test("a SQL fix counts as checked only for that exact SQL, and only the closing block is a fix", async (t) => {
  const { ui, reply, panel } = await mountFailedSql(t);
  const proposed = `${FIXED_SQL} HAVING site <> $$a  b$$`;

  await ui.click("Fix SQL");
  await reply(proposed, { ranSql: proposed.replace("a  b", "a b") });
  assert.match(panel().textContent, /Not checked/);
  await ui.click("Dismiss fix");

  await ui.click("Fix SQL");
  await reply(proposed, { ranSql: `${proposed};`, output: { total_rows: null, returned_rows: 5, truncated: true } });
  assert.match(panel().textContent, /5\+ rows$/);
  await ui.click("Dismiss fix");

  await ui.click("Fix SQL");
  await reply(FIXED_SQL, { after: "\n\nThat is only an example." });
  assert.ok(!ui.findButton("Apply"));
  assert.match(ui.text(), /only an example/);
});

test("openAgent with send submits right away when a harness is available and keeps the draft when none is", async (t) => {
  const ui = await mountAgentWorkspace(t);
  await act(async () => {
    ui.getResearch().openAgent({ draft: 'No pages matched "hello".', send: true });
  });
  await flush();

  assert.equal(ui.getResearch().active.view, "agent");
  assert.equal(ui.mockAgent.calls.startSession.length, 1);
  assert.equal(ui.mockAgent.calls.prompt.length, 1);
  assert.equal(ui.mockAgent.calls.prompt[0].prompt, 'No pages matched "hello".');

  ui.mockAgent.setHarnesses([]);
  ui.queryClient.clear();
  await act(async () => {
    ui.getResearch().openAgent({ draft: 'No pages matched "world".', send: true, newResearch: true });
  });
  await flush();

  assert.equal(ui.getResearch().active.view, "agent");
  assert.equal(ui.mockAgent.calls.startSession.length, 1);
  assert.equal(ui.getResearch().active.agent.draft, 'No pages matched "world".');
});

test("a chosen model and level apply from the next message, are remembered per harness and fall back when gone", async (t) => {
  const storage = createMemoryStorage();
  const harnesses = ["claude", "codex"].map((id) => ({ id, displayName: id, available: true, isClaude: id === "claude", detail: "Ready" }));
  const models = [
    { id: "opus", name: "Opus 5.6", isDefault: true, levels: ["low", "xhigh"] },
    { id: "haiku", name: "Haiku 5.5", isDefault: false, levels: ["low"] },
    { id: "plain", name: "Plain", isDefault: false, levels: [] },
  ];
  const mount = async (st) => {
    const mockAgent = createMockAgentBridge(harnesses);
    mockAgent.models.claude = models;
    mockAgent.models.codex = new Error("Codex isn’t signed in");
    const ui = await mountAgentWorkspace(st, { mockAgent, storage });
    await act(async () => ui.getResearch().openAgent());
    await flush();
    const button = () => document.querySelector("[data-harness-picker]");
    const column = (label) => document.querySelector(`[role="group"][aria-label="${label}"]`);
    const pick = async (label, name) => {
      const item = [...column(label).querySelectorAll('[role="menuitem"]')].find((el) => el.textContent.startsWith(name));
      await act(async () => item.click());
      await flush();
    };
    const toggle = async () => {
      await act(async () => button().click());
      await flush();
    };
    const send = async (text) => {
      await act(async () => ui.setInputValue(document.querySelector('textarea[aria-label="Ask Agent"]'), text));
      await ui.click("Send");
      return mockAgent.calls.choices.at(-1);
    };
    const emit = async (event) => {
      const { sessionId, tabId } = mockAgent.calls.startSession[0];
      await act(async () => mockAgent.emit({ sessionId, tabId, event }));
      await flush();
    };
    return { mockAgent, button, column, pick, toggle, send, emit };
  };

  await t.test("switching in a chat", async (st) => {
    const chat = await mount(st);
    assert.deepEqual(chat.mockAgent.calls.models, []);
    assert.deepEqual(await chat.send("first"), { model: null, level: null });
    await chat.emit({ type: "turnDone", stopReason: "end_turn" });
    await chat.toggle();
    await chat.pick("Reasoning", "Extra high");
    await chat.pick("claude models", "Haiku");
    assert.match(chat.button().textContent, /^Haiku 5\.5$/);
    await chat.pick("Reasoning", "Low");
    assert.deepEqual(await chat.send("second"), { model: "haiku", level: "low" });
    assert.equal(chat.mockAgent.calls.startSession.length, 1);
    assert.deepEqual(chat.mockAgent.calls.models, ["claude"]);
    await chat.pick("claude models", "Plain");
    assert.equal(chat.column("Reasoning"), null);
    await chat.pick("claude models", "Haiku");
    await chat.pick("Reasoning", "Low");
  });

  await t.test("after a restart, and when the model is gone", async (st) => {
    const chat = await mount(st);
    assert.equal(chat.button().textContent, "Haiku 5.5Low");
    await chat.toggle();
    await chat.pick("AI harness", "codex");
    assert.equal(chat.button().textContent, "codex");
    assert.match(chat.column("Model").textContent, /Default.*Codex isn’t signed in.*Try again/);
    await chat.pick("AI harness", "claude");
    assert.deepEqual(await chat.send("third"), { model: "haiku", level: "low" });
    await chat.emit({ type: "choiceUnavailable" });
    assert.match(document.body.textContent, /Haiku 5\.5 isn’t available any more, so this chat uses the default\./);
    await chat.emit({ type: "turnDone", stopReason: "end_turn" });
    assert.deepEqual(await chat.send("fourth"), { model: null, level: null });
    assert.doesNotMatch(document.body.textContent, /isn’t available any more/);
  });

  await t.test("the fallback is remembered too", async (st) => {
    const chat = await mount(st);
    assert.deepEqual(await chat.send("fifth"), { model: null, level: null });
  });
});
