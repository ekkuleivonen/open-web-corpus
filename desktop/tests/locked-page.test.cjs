const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryClientProvider, notifyManager } = require("@tanstack/react-query");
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
  assert.ok([...document.querySelectorAll("button")].some((b) => b.textContent.includes("Join again")));
  assert.ok([...document.querySelectorAll("button")].some((b) => b.textContent.includes("Start afresh")));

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
