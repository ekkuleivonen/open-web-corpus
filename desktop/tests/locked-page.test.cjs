const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryClientProvider, notifyManager, onlineManager } = require("@tanstack/react-query");
const loader = require("./loader.cjs");

const LOCKS = [
  {
    reason: "noInternet",
    title: "No internet",
    advice: "Connect. It unlocks by itself.",
    detail: null,
  },
  {
    reason: "sandboxBlocked",
    title: "Browser sandbox blocked",
    advice: "Allow running without sandbox.",
    detail: null,
  },
  {
    reason: "wrongClock",
    title: "Wrong clock",
    advice: "Set the right time or time zone.",
    detail: "This computer's clock is 2 hours ahead.",
  },
  {
    reason: "removedFromNetwork",
    title: "Removed from the network",
    advice: "Join again or start afresh.",
    detail: null,
  },
  {
    reason: "browserBroken",
    title: "Browser missing or broken",
    advice: "Install it again.",
    detail: null,
  },
];

const startingBrowser = {
  version: "145.0.0.0",
  page: null,
  browser: null,
  problem: null,
  checkedAt: null,
  sandboxBlocked: false,
  allowNoSandbox: false,
  lock: null,
};

const readyBrowser = {
  version: "145.0.0.0",
  page: "https://example.org/",
  browser: "Chromium 145.0.0.0",
  problem: null,
  checkedAt: 1700000010,
  sandboxBlocked: false,
  allowNoSandbox: false,
  lock: null,
};

function makePeer(overrides = {}) {
  return {
    networkId: "1234567890ab",
    fleetId: "fleet1",
    fleetIds: { peer1: "fleet1" },
    removed: [],
    contribution: {
      cpu_millicores: 2000,
      memory_bytes: 2 << 30,
      disk_bytes: 10 << 30,
      inbound_bytes_per_second: null,
      outbound_bytes_per_second: null,
      ip_country: null,
    },
    neighbours: {},
    peerId: "peer1",
    activeCrawls: 0,
    boardPeers: 1,
    waiting: null,
    browser: readyBrowser,
    lock: null,
    fetchMemory: null,
    softwareVersion: "0.1.32",
    solo: false,
    moving: null,
    ...overrides,
  };
}

function setupDom(t) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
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
  return { client, root };
}

test("LockedPage renders all five lock reasons with plain wording, primary actions, Logs and Settings", async (t) => {
  const { client, root } = setupDom(t);
  const sandboxCalls = [];
  let reinstallCalls = 0;
  let failSandbox = false;
  let peerActions = [];

  const control = {
    setBrowserSandbox: async (allowNoSandbox, generation) => {
      sandboxCalls.push({ allowNoSandbox, generation });
      if (failSandbox) throw new Error("permission denied");
      return {
        ...startingBrowser,
        checkedAt: 1700000001,
        sandboxBlocked: true,
        allowNoSandbox,
        lock: LOCKS[1],
      };
    },
    reinstallBrowser: async (generation) => {
      reinstallCalls += 1;
      return {
        ...startingBrowser,
        checkedAt: 1700000002,
        lock: LOCKS[4],
      };
    },
  };

  const peerLock = loader({ "@/lib/control": { control } })("@/features/peer/peer-lock");
  const { RunPeerAction } = loader({})("@/features/peer/peer-action");
  const { LockedPage } = loader({
    "@/lib/control": { control },
    "@/features/peer/peer-lock": peerLock,
    "@/features/peer/peer-action": { RunPeerAction },
    "@/features/logs/logs-screen": {
      LogsScreen: () => createElement("div", { "data-testid": "logs-view" }, "Peer logs output"),
    },
    "@/features/network/setup": {
      Heading: ({ children }) => createElement("h1", null, children),
      SetupColumn: ({ children }) => createElement("div", null, children),
      JoinNetwork: ({ children, leave }) =>
        createElement(
          "div",
          { "data-testid": "join-view" },
          children,
          createElement("button", { type: "button", onClick: leave }, "Leave join"),
        ),
      DeletePeer: ({ close }) =>
        createElement(
          "div",
          { "data-testid": "delete-view" },
          "Delete peer confirmation",
          createElement("button", { type: "button", onClick: close }, "Cancel delete"),
        ),
      StartAfresh: ({ close, network }) =>
        createElement(
          "div",
          { "data-testid": "afresh-view" },
          `Start afresh from ${network}`,
          createElement("button", { type: "button", onClick: close }, "Cancel afresh"),
        ),
    },
    "@/features/update/use-app-update": {
      useAppUpdate: () => ({
        data: {
          currentVersion: "0.1.32",
          latestVersion: "0.1.33",
          releaseUrl: null,
          state: "available",
          canSelfUpdate: true,
          blockReason: null,
          error: null,
          triggeredByFleet: false,
        },
        checkNow: () => {},
        applyUpdate: () => {},
        applyError: null,
        isApplying: false,
      }),
    },
  })("@/features/peer/locked-page");

  const statusKey = ["status", 7];
  const renderLocked = (lock, browser = { ...startingBrowser, checkedAt: 1700000000, lock }) => {
    const peer = makePeer({ browser, lock });
    client.setQueryData(statusKey, { generation: 7, ssh: null, confirm: null, network: "lab", peer });
    return act(async () =>
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(
            RunPeerAction.Provider,
            { value: (action) => peerActions.push(action) },
            createElement(LockedPage, { lock, peer, browser, generation: 7, network: "lab" }),
          ),
        ),
      ),
    );
  };

  for (const lock of LOCKS) {
    await renderLocked(lock);
    assert.ok(document.body.textContent.includes(lock.title), lock.reason);
    assert.ok(document.body.textContent.includes(lock.advice), lock.reason);
    if (lock.detail) {
      assert.ok(document.body.textContent.includes(lock.detail), lock.reason);
    }
    assert.ok(document.body.textContent.includes("Logs"), lock.reason);
    assert.ok(document.body.textContent.includes("Settings"), lock.reason);
  }

  await renderLocked(LOCKS[1], {
    ...startingBrowser,
    checkedAt: 1700000000,
    sandboxBlocked: true,
    allowNoSandbox: false,
    lock: LOCKS[1],
  });
  const enableButton = () =>
    [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Allow running without sandbox"));
  failSandbox = true;
  await act(async () => enableButton().click());
  assert.match(document.body.textContent, /permission denied/);
  failSandbox = false;
  await act(async () => enableButton().click());
  assert.deepEqual(sandboxCalls, [
    { allowNoSandbox: true, generation: 7 },
    { allowNoSandbox: true, generation: 7 },
  ]);
  const updatedBrowser = client.getQueryData(statusKey).peer.browser;
  assert.equal(updatedBrowser.allowNoSandbox, true);
  await renderLocked(LOCKS[1], updatedBrowser);
  assert.match(document.body.textContent, /Checking again…/);

  await renderLocked(LOCKS[4]);
  const installBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("Install it again"),
  );
  await act(async () => installBtn.click());
  assert.equal(reinstallCalls, 1);

  await renderLocked(LOCKS[3]);
  const joinAgainBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("Join again"),
  );
  const startAfreshBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("Start afresh"),
  );
  assert.ok(joinAgainBtn);
  assert.ok(startAfreshBtn);
  await act(async () => joinAgainBtn.click());
  assert.ok(document.querySelector('[data-testid="join-view"]'));
  assert.match(document.body.textContent, /new peer ID/);
  await act(async () =>
    [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Back")).click(),
  );
  await act(async () =>
    [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Start afresh")).click(),
  );
  assert.ok(document.querySelector('[data-testid="afresh-view"]'));
  assert.match(document.body.textContent, /Start afresh from lab/);
  await act(async () =>
    [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Back")).click(),
  );

  await renderLocked(LOCKS[0]);
  const logsBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Logs");
  await act(async () => logsBtn.click());
  assert.ok(document.querySelector('[data-testid="logs-view"]'));
  const backFromLogs = [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Back"));
  await act(async () => backFromLogs.click());
  assert.ok(document.body.textContent.includes("No internet"));

  const settingsBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Settings");
  await act(async () => settingsBtn.click());
  assert.match(document.body.textContent, /Network/);
  assert.match(document.body.textContent, /Update/);
  assert.match(document.body.textContent, /Update to 0\.1\.33/);
  assert.match(document.body.textContent, /Delete peer…/);
  const restartBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Restart peer");
  await act(async () => restartBtn.click());
  assert.deepEqual(peerActions, ["restart"]);
  const deleteBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Delete peer…");
  await act(async () => deleteBtn.click());
  assert.ok(document.querySelector('[data-testid="delete-view"]'));
});

test("Workspace shows neutral startup screen before first check, opens straight when ready, and preserves unsaved SQL across lock and unlock", async (t) => {
  const { client, root } = setupDom(t);
  let draftValue = "";

  const peerLock = loader({ "@/lib/control": { control: {} } })("@/features/peer/peer-lock");

  const { Workspace } = loader({
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: () => "/browse",
    },
    "@/features/peer/peer-lock": peerLock,
    "@/features/peer/locked-page": {
      LockedPage: ({ lock }) =>
        createElement("div", { "data-testid": "locked-overlay" }, `${lock.title} — ${lock.advice}`),
    },
    "@/features/network/setup": {
      MessagePage: ({ children }) => createElement("div", null, children),
      WaitingPage: ({ children }) =>
        createElement("div", { "data-testid": "starting-screen" }, createElement("h1", { role: "status" }, children)),
    },
    "@/features/update/use-app-update": { useFleetUpdateWatcher: () => {} },
    "@/features/crawls/crawls-screen": {
      CrawlsScreen: () => null,
      CrawlView: ({ children }) => children,
    },
    "@/features/crawls/new-crawl-dialog": { NewCrawlDialog: () => null },
    "@/features/browse/browse-screen": { BrowseScreen: () => null },
    "@/features/agent/agent-screen": { AgentScreen: () => null },
    "@/features/logs/logs-screen": { LogsScreen: () => null },
    "@/features/network/network-screen": { NetworkScreen: () => null },
    "@/features/views/views-screen": { ViewsScreen: () => null },
    "@/features/peer/queries": { useStatus: () => ({}) },
    "@/features/network/queries": {
      replacingPeer: ["replacing"],
      useChoices: () => ({ data: null }),
      useChangeConnection: () => ({ isPending: false, mutate: () => {} }),
    },
    "@/features/network/start-page": { StartPage: () => null },
    "@/features/network/connection-state": { connectionState: () => "workspace" },
    "@/features/peer/peer-action": { RunPeerAction: { Provider: ({ children }) => children } },
    "@/lib/control": { control: {} },
    "./menu-bar": { MenuBar: () => null },
    "./menu-commands": { MenuCommands: () => null },
    "./network-scope": { NetworkScope: () => null },
    "./research-header": { ResearchHeader: () => null },
    "./research-sidebar": { ResearchSidebar: () => null },
    "./status-bar": { StatusBar: () => null },
    "./research": {
      ResearchProvider: ({ children }) => children,
      useResearch: () => ({
        researches: [
          {
            id: "r1",
            view: "sql",
            browse: {},
            sql: { sql: draftValue },
            agent: {},
          },
        ],
        activeResearchId: "r1",
        operationalView: null,
        openOperational: () => {},
        setResearchView: () => {},
      }),
    },
    "@/features/query/query-screen": {
      QueryScreen: () => {
        const { useState } = require("react");
        const [text, setText] = useState("SELECT * FROM pages");
        draftValue = text;
        return createElement("textarea", {
          "data-testid": "sql-editor",
          value: text,
          onChange: (event) => setText(event.target.value),
        });
      },
    },
  })("@/app/shell");

  const scope = { generation: 1, networkId: "net1" };
  const renderWorkspace = (peer) =>
    act(async () =>
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(Workspace, { scope, peer, network: "lab" }),
        ),
      ),
    );

  await renderWorkspace(makePeer({ browser: startingBrowser, lock: null }));
  assert.ok(document.querySelector('[data-testid="starting-screen"]'));
  assert.match(document.body.textContent, /Starting OWC…/);
  assert.equal(document.querySelector('[role="alert"]'), null);
  assert.equal(document.querySelector("button"), null);
  assert.equal(document.querySelector('[data-testid="sql-editor"]'), null);

  await renderWorkspace(makePeer({ browser: readyBrowser, lock: null }));
  assert.equal(document.querySelector('[data-testid="starting-screen"]'), null);
  assert.equal(document.querySelector('[data-testid="locked-overlay"]'), null);
  const editor = document.querySelector('[data-testid="sql-editor"]');
  assert.ok(editor);

  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set;
    setter.call(editor, "SELECT url FROM pages WHERE site = 'example.org'");
    editor.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(document.querySelector('[data-testid="sql-editor"]').value, "SELECT url FROM pages WHERE site = 'example.org'");

  await renderWorkspace(
    makePeer({
      browser: { ...readyBrowser, lock: LOCKS[0] },
      lock: LOCKS[0],
    }),
  );
  assert.ok(document.querySelector('[data-testid="locked-overlay"]'));
  assert.match(document.body.textContent, /No internet — Connect\. It unlocks by itself\./);
  const editorWhileLocked = document.querySelector('[data-testid="sql-editor"]');
  assert.ok(editorWhileLocked);
  assert.equal(editorWhileLocked.closest('[aria-hidden="true"]') !== null, true);

  await renderWorkspace(makePeer({ browser: readyBrowser, lock: null }));
  assert.equal(document.querySelector('[data-testid="locked-overlay"]'), null);
  assert.equal(
    document.querySelector('[data-testid="sql-editor"]').value,
    "SELECT url FROM pages WHERE site = 'example.org'",
  );

  await renderWorkspace(
    makePeer({
      browser: readyBrowser,
      lock: null,
      fetchMemory: { availableBytes: 512 << 20, neededBytes: 768 << 20, enough: false },
    }),
  );
  assert.equal(document.querySelector('[data-testid="locked-overlay"]'), null);
});

test("StatusBar and BrowserStatusSection reflect unified lock state, low memory without locking, and sandbox toggle", async (t) => {
  function renderStatus(browser, lock, fetchMemory) {
    const peerLock = loader({ "@/lib/control": { control: {} } })("@/features/peer/peer-lock");
    const { StatusBar } = loader({
      "@tanstack/react-router": { Link: "a" },
      "@/app/research": { useOptionalResearch: () => null },
      "@/features/peer/peer-lock": peerLock,
      "@/features/network/invitations": { InviteDialog: () => null, InviteSomeone: () => null },
      "@/features/computers/menu": { ComputersMenu: () => null },
      "@/features/network/queries": {
        useChoices: () => ({
          data: { selected: { ssh: null, data: null }, saved: [], generation: 3 },
        }),
      },
      "@/features/peer/queries": {
        useStatus: () => ({
          isPending: false,
          isError: false,
          data: {
            generation: 3,
            network: "lab",
            peer: makePeer({ browser, lock, fetchMemory, neighbours: { other: null } }),
          },
        }),
      },
      "@/lib/control": {},
      "@/app/session": { lastActionError: loader({})("@/lib/store").createStore(null) },
    })("@/app/status-bar");
    return renderToStaticMarkup(createElement(StatusBar));
  }

  assert.match(renderStatus(readyBrowser, LOCKS[0]), /No internet/);
  assert.match(renderStatus(readyBrowser, null), />Running</);
  const short = { availableBytes: 512 << 20, neededBytes: 768 << 20, enough: false };
  assert.match(renderStatus(readyBrowser, null, short), />Waiting for memory</);
  assert.match(renderStatus(readyBrowser, null, short), /768 MiB needed, 512 MiB offered/);

  const { client, root } = setupDom(t);
  const calls = [];
  const completeWithoutSandbox = { ...readyBrowser, allowNoSandbox: true };
  const peerLock = loader({
    "@/lib/control": {
      control: {
        setBrowserSandbox: async (allowNoSandbox, generation) => {
          calls.push({ allowNoSandbox, generation });
          return { ...completeWithoutSandbox, allowNoSandbox };
        },
      },
    },
  })("@/features/peer/peer-lock");
  const { BrowserStatusSection } = loader({
    "@/features/peer/peer-lock": peerLock,
    "@/components/layout/screen": {
      InspectorSection: ({ title, children }) => createElement("section", {}, title, children),
      PropertyList: ({ rows }) =>
        createElement(
          "dl",
          {},
          rows.map(([label, value]) => createElement("div", { key: label }, label, value)),
        ),
    },
  })("@/features/peer/browser-status");

  await act(async () =>
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(BrowserStatusSection, { browser: completeWithoutSandbox, generation: 5 }),
      ),
    ),
  );
  assert.match(document.body.textContent, /Complete \(without sandbox\).*Require sandbox/);
  await act(async () => document.querySelector("button").click());
  assert.deepEqual(calls, [{ allowNoSandbox: false, generation: 5 }]);
});

test("Locked Workspace suspends Ctrl+W, Escape, and open Radix dialogs without losing SQL or blocking clicks", async (t) => {
  const { client, root } = setupDom(t);
  const prevCustomEvent = global.CustomEvent;
  const prevEvent = global.Event;
  global.HTMLElement = window.HTMLElement;
  global.Element = window.Element;
  global.Node = window.Node;
  global.Event = window.Event;
  global.CustomEvent = window.CustomEvent;
  global.KeyboardEvent = window.KeyboardEvent;
  global.MouseEvent = window.MouseEvent;
  global.PointerEvent = window.MouseEvent;
  global.getComputedStyle = window.getComputedStyle;
  global.MutationObserver = window.MutationObserver;
  global.NodeFilter = window.NodeFilter;
  global.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  t.after(() => {
    delete global.HTMLElement;
    delete global.Element;
    delete global.Node;
    global.Event = prevEvent;
    global.CustomEvent = prevCustomEvent;
    delete global.KeyboardEvent;
    delete global.MouseEvent;
    delete global.PointerEvent;
    delete global.getComputedStyle;
    delete global.MutationObserver;
    delete global.NodeFilter;
    delete global.ResizeObserver;
  });

  const dialogMod = loader({})("@/components/ui/dialog");
  const { Editor } = loader({
    "@/components/ui/dialog": dialogMod,
  })("@/features/network/contribution");
  const { SaveViewDialog } = loader({
    "@/components/ui/dialog": dialogMod,
    "@/features/views/queries": {
      useViews: () => ({ data: [], isSuccess: true }),
      useSaveView: () => ({ isPending: false, mutateAsync: async () => ({ name: "saved" }) }),
    },
  })("@/features/views/save-view-dialog");
  const researchState = loader({})("@/app/research-state");
  const researchMod = loader({
    "@/app/research-state": researchState,
    "./research-state": researchState,
    "@/features/agent/state": loader({})("@/features/agent/state"),
    "@/features/browse/fetch-now": { fetchUrlNow: async () => {} },
    "@/features/browse/history": {
      canGoBack: () => false,
      canGoForward: () => false,
      goBack: (h) => h,
      goForward: (h) => h,
      pushHistory: (h) => h,
    },
    "@/lib/control": { control: { sql: async () => ({ columns: [], rows: [], coverage: "", indexingUncertain: false, elapsedMs: 0 }) } },
    "@/lib/native": { isMac: false, shortcut: (k) => `Ctrl+${k}` },
  })("@/app/research");
  const peerLock = loader({ "@/lib/control": { control: {} } })("@/features/peer/peer-lock");
  const { LoadingProgress } = loader({})("@/components/loading-progress");

  let escapeCancels = 0;
  let lockedClicks = 0;
  let openDialogKind = null;

  const GiB = 2 ** 30;
  const recommended = { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 45 * GiB };
  const limits = { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 45 * GiB };

  const { Workspace } = loader({
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: () => "/browse",
    },
    "@/components/ui/dialog": dialogMod,
    "@/features/peer/peer-lock": peerLock,
    "@/features/peer/locked-page": {
      LockedPage: ({ lock }) =>
        createElement(
          "div",
          { "data-locked-page": lock.reason, className: "pointer-events-auto" },
          createElement("h1", null, lock.title),
          createElement(
            "button",
            {
              type: "button",
              "data-testid": "locked-action",
              onClick: () => {
                lockedClicks += 1;
              },
            },
            "Logs",
          ),
        ),
    },
    "@/features/network/setup": {
      MessagePage: ({ children }) => createElement("div", null, children),
      WaitingPage: ({ children }) => createElement("div", null, children),
    },
    "@/features/update/use-app-update": { useFleetUpdateWatcher: () => {} },
    "@/features/crawls/crawls-screen": {
      CrawlsScreen: () => null,
      CrawlView: ({ children }) => children,
    },
    "@/features/crawls/new-crawl-dialog": { NewCrawlDialog: () => null },
    "@/features/browse/browse-screen": {
      BrowseScreen: ({ researchId }) => {
        const { useResearch } = researchMod;
        const { setResearchView } = useResearch();
        return createElement(
          "button",
          { type: "button", "data-testid": `open-sql-${researchId}`, onClick: () => setResearchView("sql") },
          "SQL",
        );
      },
    },
    "@/features/agent/agent-screen": { AgentScreen: () => null },
    "@/features/logs/logs-screen": { LogsScreen: () => null },
    "@/features/network/network-screen": { NetworkScreen: () => null },
    "@/features/views/views-screen": { ViewsScreen: () => null },
    "@/features/peer/queries": { useStatus: () => ({}) },
    "@/features/network/queries": {
      replacingPeer: ["replacing"],
      useChoices: () => ({ data: null }),
      useChangeConnection: () => ({ isPending: false, mutate: () => {} }),
    },
    "@/features/network/start-page": { StartPage: () => null },
    "@/features/network/connection-state": { connectionState: () => "workspace" },
    "@/features/peer/peer-action": { RunPeerAction: { Provider: ({ children }) => children } },
    "@/lib/control": { control: {} },
    "./menu-bar": { MenuBar: () => null },
    "./menu-commands": { MenuCommands: () => null },
    "./network-scope": { NetworkScope: () => null },
    "./research-header": { ResearchHeader: () => null },
    "./research-sidebar": { ResearchSidebar: () => null },
    "./status-bar": { StatusBar: () => null },
    "./research": researchMod,
    "@/features/query/query-screen": {
      QueryScreen: ({ scope, researchId, sqlState }) => {
        const { useState } = require("react");
        const { setSqlText } = researchMod.useResearch();
        const [activeDialog, setActiveDialog] = useState(null);
        openDialogKind = setActiveDialog;
        return createElement(
          "div",
          null,
          createElement("textarea", {
            "data-testid": "real-sql-editor",
            "data-research": researchId,
            value: sqlState.sql,
            onChange: (event) => setSqlText(researchId, event.target.value),
          }),
          createElement(LoadingProgress, {
            startedAt: Date.now(),
            label: "Running SQL…",
            onCancel: () => {
              escapeCancels += 1;
            },
          }),
          activeDialog === "contribution" &&
            createElement(Editor, {
              name: "lab",
              recommended,
              maximum: recommended,
              limits,
              save: () => setActiveDialog(null),
              cancel: () => setActiveDialog(null),
            }),
          activeDialog === "save-view" &&
            createElement(SaveViewDialog, {
              scope,
              sql: sqlState.sql,
              onClose: () => setActiveDialog(null),
              onSaved: () => setActiveDialog(null),
            }),
        );
      },
    },
  })("@/app/shell");

  const scope = { generation: 1, networkId: "net1" };
  const renderWorkspace = (peer) =>
    act(async () =>
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(Workspace, { scope, peer, network: "lab" }),
        ),
      ),
    );

  await renderWorkspace(makePeer({ browser: readyBrowser, lock: null }));
  await act(async () => document.querySelector('[data-testid="open-sql-research-1"]').click());

  const editor = document.querySelector('[data-testid="real-sql-editor"]');
  const initialId = editor.getAttribute("data-research");
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set;
    setter.call(editor, "SELECT url FROM pages LIMIT 5");
    editor.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(document.querySelector('[data-testid="real-sql-editor"]').value, "SELECT url FROM pages LIMIT 5");

  await act(async () => openDialogKind("contribution"));
  assert.ok(document.querySelector('[role="dialog"]'));
  assert.equal(document.body.style.pointerEvents, "none");
  const cpuInput = document.querySelector("#cpu_millicores");
  assert.equal(cpuInput.value, "2");
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
    setter.call(cpuInput, "1");
    cpuInput.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(document.querySelector("#cpu_millicores").value, "1");

  await renderWorkspace(
    makePeer({
      browser: { ...readyBrowser, lock: LOCKS[0] },
      lock: LOCKS[0],
    }),
  );
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.notEqual(document.body.style.pointerEvents, "none");

  const lockedBtn = document.querySelector('[data-testid="locked-action"]');
  assert.ok(lockedBtn);
  lockedBtn.focus();
  assert.equal(document.activeElement, lockedBtn);
  await act(async () => {
    lockedBtn.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true }));
    lockedBtn.click();
  });
  assert.equal(lockedClicks, 1);

  await act(async () => {
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "w", ctrlKey: true, bubbles: true, cancelable: true }));
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.equal(escapeCancels, 0);

  await renderWorkspace(makePeer({ browser: readyBrowser, lock: null }));
  const restoredEditor = document.querySelector('[data-testid="real-sql-editor"]');
  assert.equal(restoredEditor.getAttribute("data-research"), initialId);
  assert.equal(restoredEditor.value, "SELECT url FROM pages LIMIT 5");

  const restoredContribution = document.querySelector('[role="dialog"]');
  assert.ok(restoredContribution);
  assert.equal(document.body.style.pointerEvents, "none");
  assert.equal(document.querySelector("#cpu_millicores").value, "1");
  await act(async () => {
    const closeBtn = restoredContribution.querySelector('[data-slot="dialog-close"]');
    closeBtn.focus();
    closeBtn.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    document.querySelector('[data-testid="real-sql-editor"]').focus();
  });
  assert.ok(document.querySelector('[role="dialog"]'));
  assert.ok(restoredContribution.contains(document.activeElement));
  assert.equal(document.querySelector("#cpu_millicores").value, "1");

  await act(async () => openDialogKind("save-view"));
  const nameInput = document.querySelector("#view-name");
  const descInput = document.querySelector("#view-description");
  await act(async () => {
    const inputSetter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
    inputSetter.call(nameInput, "top_pages");
    nameInput.dispatchEvent(new window.Event("input", { bubbles: true }));
    const areaSetter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set;
    areaSetter.call(descInput, "Pages to inspect");
    descInput.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.equal(document.querySelector("#view-name").value, "top_pages");
  assert.equal(document.querySelector("#view-description").value, "Pages to inspect");

  await renderWorkspace(
    makePeer({
      browser: { ...readyBrowser, lock: LOCKS[0] },
      lock: LOCKS[0],
    }),
  );
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.notEqual(document.body.style.pointerEvents, "none");

  await renderWorkspace(makePeer({ browser: readyBrowser, lock: null }));
  const restoredSaveView = document.querySelector('[role="dialog"]');
  assert.ok(restoredSaveView);
  assert.equal(document.body.style.pointerEvents, "none");
  assert.equal(document.querySelector("#view-name").value, "top_pages");
  assert.equal(document.querySelector("#view-description").value, "Pages to inspect");
  await act(async () => {
    const closeBtn = restoredSaveView.querySelector('[data-slot="dialog-close"]');
    closeBtn.focus();
    closeBtn.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    document.querySelector('[data-testid="real-sql-editor"]').focus();
  });
  assert.ok(document.querySelector('[role="dialog"]'));
  assert.ok(restoredSaveView.contains(document.activeElement));
  assert.equal(document.querySelector("#view-name").value, "top_pages");
  assert.equal(document.querySelector("#view-description").value, "Pages to inspect");
});

test("Logs loads from the locked page when the browser reports offline", async (t) => {
  const { client, root } = setupDom(t);
  onlineManager.setOnline(false);
  t.after(() => {
    onlineManager.setOnline(true);
  });

  let logCalls = 0;
  const control = {
    logs: async (generation, level) => {
      logCalls += 1;
      return [
        {
          id: "log-1",
          fields: {
            timestamp: "2026-12-27T08:00:00Z",
            level: "WARN",
            message: "browser check failed",
            detail: "net::ERR_TUNNEL_CONNECTION_FAILED",
          },
        },
      ];
    },
  };

  const logsQueries = loader({ "@/lib/control": { control } })("@/features/logs/queries");
  const statusData = {
    generation: 9,
    ssh: null,
    confirm: null,
    network: "lab",
    peer: makePeer({
      browser: { ...startingBrowser, checkedAt: 1700000000, lock: LOCKS[0] },
      lock: LOCKS[0],
    }),
  };
  const resizable = loader({})("@/components/layout/resizable");
  const { LogsScreen } = loader({
    "./queries": logsQueries,
    "./resizable": resizable,
    "@/components/layout/resizable": resizable,
    "@/features/peer/queries": {
      useStatus: () => ({ isSuccess: true, data: statusData }),
    },
    "@/lib/native": { copyText: () => {}, showContextMenu: async () => {} },
    "@/components/data-table": {
      DataTable: ({ rows, columns }) =>
        createElement(
          "div",
          { "data-testid": "logs-table" },
          rows.map((row) =>
            createElement(
              "div",
              { key: row.id },
              columns.map((col) => createElement("span", { key: col.key }, col.cell(row))),
            ),
          ),
        ),
    },
  })("@/features/logs/logs-screen");

  const peerLock = loader({ "@/lib/control": { control } })("@/features/peer/peer-lock");
  const { RunPeerAction } = loader({})("@/features/peer/peer-action");
  const { LockedPage } = loader({
    "@/lib/control": { control },
    "@/features/peer/peer-lock": peerLock,
    "@/features/peer/peer-action": { RunPeerAction },
    "@/features/logs/logs-screen": { LogsScreen },
    "@/features/network/setup": {
      Heading: ({ children }) => createElement("h1", null, children),
      SetupColumn: ({ children }) => createElement("div", null, children),
      JoinNetwork: () => null,
      DeletePeer: () => null,
      StartAfresh: () => null,
    },
    "@/features/update/use-app-update": {
      useAppUpdate: () => ({
        data: undefined,
        checkNow: () => {},
        applyUpdate: () => {},
        applyError: null,
        isApplying: false,
      }),
    },
  })("@/features/peer/locked-page");

  await act(async () =>
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(
          RunPeerAction.Provider,
          { value: () => {} },
          createElement(LockedPage, {
            lock: LOCKS[0],
            peer: statusData.peer,
            browser: statusData.peer.browser,
            generation: 9,
            network: "lab",
          }),
        ),
      ),
    ),
  );

  const logsBtn = [...document.querySelectorAll("button")].find((b) => b.textContent === "Logs");
  await act(async () => logsBtn.click());
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });

  assert.ok(logCalls >= 1, `expected control.logs to be called offline, got ${logCalls}`);
  assert.ok(document.querySelector('[data-testid="logs-table"]'));
  assert.match(document.body.textContent, /browser check failed/);
  assert.match(document.body.textContent, /net::ERR_TUNNEL_CONNECTION_FAILED/);
});

test("StartAfresh and DeletePeer handle a removed peer safely", async (t) => {
  const { client, root } = setupDom(t);
  const reviewCalls = [];
  const finishCalls = [];
  const deleteCalls = [];
  let closed = 0;
  let started = 0;

  const control = {
    reviewSetup: async (input) => {
      reviewCalls.push(input);
      return {
        action: "solo",
        name: "Solo mode",
        fingerprint: "fp-solo",
        recommended: { cpu_millicores: 2000, memory_bytes: 2 << 30, disk_bytes: 10 << 30 },
        replaces: null,
        moves: { archiveFiles: 3, archiveBytes: 4096 },
      };
    },
    finishSetup: async (input, fingerprint, limits, replace, generation, discard) => {
      finishCalls.push({ input, fingerprint, limits, replace, generation, discard });
      return { generation: generation + 1, selected: { ssh: null, data: null }, saved: [] };
    },
    reviewDelete: async () => ({
      kind: "peer",
      network: "lab",
      peerId: "peer1",
      olderFolder: null,
      archiveFiles: 3,
      archiveBytes: 4096,
      archiveFolder: "/tmp/archive",
      removed: true,
      fingerprint: "fp-del",
      interrupted: null,
    }),
    deletePeer: async (fingerprint, discard) => {
      deleteCalls.push({ fingerprint, discard });
      return { generation: 8, selected: null, saved: [] };
    },
  };

  const { StartAfresh, DeletePeer } = loader({
    "@/lib/control": { control },
    "@/features/computers/list": { useComputers: () => ({ computers: [] }) },
    "@/features/computers/steps": {
      handoverProblem: () => null,
      handoverProgress: () => "Deleting…",
      useStep: () => null,
    },
    "@/features/network/queries": {
      replacingPeer: () => {},
      useChangeConnection: () => ({
        isPending: false,
        error: null,
        reset: () => {},
        mutate: (fn, opts) => {
          void Promise.resolve(fn()).then(() => opts?.onSuccess?.());
        },
      }),
    },
    "@/app/session": { autoOpen: { set: () => {} } },
    "@tauri-apps/api/window": {
      getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }),
    },
  })("@/features/network/setup");

  await act(async () =>
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(StartAfresh, {
          generation: 7,
          network: "lab",
          close: () => {
            closed += 1;
          },
          started: () => {
            started += 1;
          },
        }),
      ),
    ),
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });

  assert.deepEqual(reviewCalls, [{ source: "solo" }]);
  assert.match(document.body.textContent, /Start afresh in solo mode/);
  assert.match(document.body.textContent, /pages your fleet fetched/);
  const startBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("Start in solo mode"),
  );
  assert.ok(startBtn);
  await act(async () => startBtn.click());
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.equal(finishCalls.length, 1);
  assert.deepEqual(finishCalls[0], {
    input: { source: "solo" },
    fingerprint: "fp-solo",
    limits: {},
    replace: false,
    generation: 7,
    discard: false,
  });
  assert.equal(started, 1);

  await act(async () =>
    root.render(
      createElement(
        QueryClientProvider,
        { client },
        createElement(DeletePeer, {
          close: () => {
            closed += 1;
          },
        }),
      ),
    ),
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });

  assert.match(document.body.textContent, /removed from its network/);
  assert.match(document.body.textContent, /3 archive files/);
  assert.match(document.body.textContent, /Join again or start afresh in solo mode/);
  const delBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("Delete anyway"),
  );
  assert.ok(delBtn);
  await act(async () => delBtn.click());
  assert.deepEqual(deleteCalls, [{ fingerprint: "fp-del", discard: true }]);
  assert.equal(closed, 0);
});
