const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryClientProvider, notifyManager } = require("@tanstack/react-query");
const loader = require("./loader.cjs");

const blocked = {
  version: "145.0.0.0",
  page: null,
  browser: null,
  problem: "sandbox blocked",
  checkedAt: 1700000000,
  sandboxBlocked: true,
  allowNoSandbox: false,
};

const completeWithoutSandbox = {
  version: "145.0.0.0",
  page: "https://example.org/",
  browser: "Chromium 145.0.0.0",
  problem: null,
  checkedAt: 1700000010,
  sandboxBlocked: false,
  allowNoSandbox: true,
};

const completeWithSandbox = {
  ...completeWithoutSandbox,
  allowNoSandbox: false,
};

test("BrowserSandboxBanner shows one-click enable in Workspace and Finish, updates status cache, and reports errors", async (t) => {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient();
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const calls = [];
  let failNext = false;
  let invalidated = 0;
  const originalInvalidate = client.invalidateQueries.bind(client);
  client.invalidateQueries = (...args) => {
    invalidated += 1;
    return originalInvalidate(...args);
  };

  const control = {
    setBrowserSandbox: async (allowNoSandbox, generation) => {
      calls.push({ allowNoSandbox, generation });
      if (failNext) throw new Error("permission denied");
      return { ...blocked, allowNoSandbox };
    },
  };

  const { BrowserSandboxBanner } = loader({
    "@/lib/control": { control },
  })("@/features/peer/browser-sandbox");

  const statusKey = ["status", 7];
  client.setQueryData(statusKey, {
    generation: 7,
    ssh: "vps",
    confirm: null,
    network: "lab",
    peer: { peerId: "abc", browser: blocked },
  });

  const renderBanner = (browser, variant = "bar") =>
    act(async () =>
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(BrowserSandboxBanner, { browser, generation: 7, variant }),
        ),
      ),
    );

  await renderBanner(completeWithSandbox);
  assert.equal(document.body.textContent, "");

  await renderBanner(blocked, "bar");
  assert.match(
    document.body.textContent,
    /This peer’s browser sandbox was blocked by its operating system, so it cannot crawl or answer SQL yet\./,
  );
  assert.match(document.body.textContent, /Allow running without sandbox/);

  failNext = true;
  await act(async () => {
    document.querySelector("button").click();
  });
  assert.match(document.body.textContent, /permission denied/);
  assert.deepEqual(calls, [{ allowNoSandbox: true, generation: 7 }]);

  failNext = false;
  await act(async () => {
    document.querySelector("button").click();
  });
  assert.deepEqual(calls, [
    { allowNoSandbox: true, generation: 7 },
    { allowNoSandbox: true, generation: 7 },
  ]);
  assert.equal(invalidated, 1);
  assert.equal(client.getQueryData(statusKey).peer.browser.allowNoSandbox, true);

  await renderBanner(client.getQueryData(statusKey).peer.browser, "card");
  assert.match(document.body.textContent, /Running without sandbox is enabled\. Checking the peer’s browser…/);
  assert.ok(document.querySelector("button") === null);
});

test("StatusBar reflects blocked sandbox, checking state, and running peer", () => {
  function renderStatus(browser, fetchMemory) {
    const { StatusBar } = loader({
      "@tanstack/react-router": { Link: "a" },
      "@/app/research": { useOptionalResearch: () => null },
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
            peer: {
              networkId: "1234567890ab",
              boardPeers: 1,
              neighbours: { other: null },
              activeCrawls: 0,
              browser,
              fetchMemory,
            },
          },
        }),
      },
      "@/lib/control": {},
      "@/app/session": { lastActionError: loader({})("@/lib/store").createStore(null) },
    })("@/app/status-bar");
    return renderToStaticMarkup(createElement(StatusBar));
  }

  const blockedHtml = renderStatus(blocked);
  assert.match(blockedHtml, /bg-warning/);
  assert.match(blockedHtml, /Browser sandbox blocked/);

  const checkingHtml = renderStatus({ ...blocked, allowNoSandbox: true });
  assert.match(checkingHtml, /bg-info/);
  assert.match(checkingHtml, /Checking browser…/);

  const readyHtml = renderStatus(completeWithoutSandbox);
  assert.match(readyHtml, /bg-success/);
  assert.match(readyHtml, />Running</);

  const short = { availableBytes: 512 << 20, neededBytes: 768 << 20, enough: false };
  const waiting = renderStatus(completeWithSandbox, short);
  assert.match(waiting, /bg-warning/);
  assert.match(waiting, />Waiting for memory</);
  assert.match(waiting, /768 MiB needed, 512 MiB offered/);
  assert.match(renderStatus(blocked, short), /Browser sandbox blocked/);
  const enough = renderStatus(completeWithSandbox, { ...short, enough: true, availableBytes: 768 << 20 });
  assert.match(enough, />Running</);
  assert.match(enough, /Enough memory .*768 MiB needed, 768 MiB offered/);
});

test("BrowserStatusSection shows status details and toggles sandbox requirement", async (t) => {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient();
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const calls = [];
  const { BrowserStatusSection } = loader({
    "@/lib/control": {
      control: {
        setBrowserSandbox: async (allowNoSandbox, generation) => {
          calls.push({ allowNoSandbox, generation });
          return { ...completeWithoutSandbox, allowNoSandbox };
        },
      },
    },
    "@/lib/native": {},
    "@/features/network/invitations": { Invitations: () => null },
    "@/components/layout/screen": {
      Screen: ({ children }) => children,
      EmptyState: ({ children }) => children,
      InspectorSection: ({ title, children }) => createElement("section", {}, title, children),
      PropertyList: ({ rows }) =>
        createElement(
          "dl",
          {},
          rows.map(([label, value]) => createElement("div", { key: label }, label, value)),
        ),
    },
    "./details": { PeerLabel: () => null, Details: () => null, Rename: () => null },
    "./fleet": {},
    "./peer-action": { RunPeerAction: {} },
    "./queries": { useStatus: () => ({}) },
    "./remote": { RemoteControls: () => null },
  })("@/features/peer/browser-status");

  const renderSection = (browser) =>
    act(async () =>
      root.render(
        createElement(
          QueryClientProvider,
          { client },
          createElement(BrowserStatusSection, { browser, generation: 5 }),
        ),
      ),
    );

  await renderSection(blocked);
  assert.match(document.body.textContent, /Browser.*Sandbox blocked.*145\.0\.0\.0.*Allow running without sandbox/);

  await renderSection(completeWithoutSandbox);
  assert.match(
    document.body.textContent,
    /Browser.*Complete \(without sandbox\).*Chromium 145\.0\.0\.0.*Require sandbox/,
  );
  await act(async () => {
    document.querySelector("button").click();
  });
  assert.deepEqual(calls, [{ allowNoSandbox: false, generation: 5 }]);

  await renderSection(completeWithSandbox);
  assert.match(document.body.textContent, /Complete.*Chromium 145\.0\.0\.0/);
  assert.doesNotMatch(document.body.textContent, /Require sandbox|Allow running without sandbox/);
});
