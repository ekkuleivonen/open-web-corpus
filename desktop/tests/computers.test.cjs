const assert = require("node:assert/strict");
const { test } = require("node:test");
const { act, createElement } = require("react");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");

const here = { ssh: null, data: null };
const studio = { ssh: "studio", data: null };
const saved = (target, peerId = "saved-id") => ({ target, peerId });
const running = { networkId: "ef".repeat(32), name: "Nordic news", peerId: "found-id", state: "running" };

async function mount(t, choices, overrides = {}) {
  const { window } = new JSDOM("<main></main>", { pretendToBeVisual: true });
  Object.assign(global, {
    window,
    document: window.document,
    HTMLElement: window.HTMLElement,
    Element: window.Element,
    Node: window.Node,
    NodeFilter: window.NodeFilter,
    MutationObserver: window.MutationObserver,
    CustomEvent: window.CustomEvent,
    getComputedStyle: window.getComputedStyle,
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  const { createRoot } = require("react-dom/client");
  const { QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  const client = new QueryClient();
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
  });
  const calls = [];
  const record = (name, next = () => ({ ...choices, generation: choices.generation + 1 })) => async (...args) => {
    calls.push([name, ...args]);
    return next(...args);
  };
  const control = {
    discover: async () => null,
    selectConnection: record("select"),
    quickStart: record("quickStart"),
    saveConnection: record("save"),
    forgetConnection: record("forget"),
    deletePeer: record("delete"),
    peerAction: record("peerAction"),
    reviewDelete: async () => ({
      kind: "peer", network: "Nordic news", peerId: "saved-id", olderFolder: null,
      archiveFiles: 2, archiveBytes: 512, archiveFolder: "/private/archive", fingerprint: "reviewed",
    }),
    ...Object.fromEntries(Object.entries(overrides).map(([name, next]) => [name, name === "discover" ? next : record(name, next)])),
  };
  const session = {
    autoOpen: loader({})("@/lib/store").createStore(true),
    completedSetup: { set() {} },
    reportActionError() {},
  };
  const load = loader({
    "@/app/session": session,
    "@/lib/control": { control },
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => "new-network-page" },
    "@/features/network/remote-update": { RemoteUpdate: () => "remote-update-page" },
    "@/features/network/invitations": { InviteSomeone: () => null, Invitations: () => null },
    "@/features/network/contribution": { ContributionReview: () => null },
    "@tanstack/react-router": { useNavigate: () => () => {} },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const render = async (element) => {
    await act(async () => root.render(createElement(QueryClientProvider, { client }, element)));
    await settle();
  };
  const { StartPage } = load("@/features/network/start-page");
  const page = (state = "choose", status = {}) =>
    render(createElement(StartPage, { choices: { data: choices }, status, state }));
  const button = (label) => [...document.querySelectorAll("button")].find((el) => el.textContent.includes(label));
  const click = async (label) => {
    assert.ok(button(label), `missing button: ${label}`);
    await act(async () => button(label).click());
    await settle();
  };
  const type = async (field, value) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(field, value);
      field.dispatchEvent(new window.Event("input", { bubbles: true }));
    });
  };
  return { calls, session, load, render, page, button, click, type, settle, text: () => document.body.textContent };
}

test("with nothing selected the app opens this computer’s peer, or sets one up if there is none", async (t) => {
  const known = await mount(t, { generation: 7, selected: null, saved: [saved(studio), saved(here)] });
  await known.page();
  assert.deepEqual(known.calls, [["select", here]]);

  const fresh = await mount(t, { generation: 7, selected: null, saved: [] });
  await fresh.page();
  assert.deepEqual(fresh.calls, [["quickStart", 7]]);
});

test("a computer used only to reach others is not given a peer until the person chooses it", async (t) => {
  const ui = await mount(t, { generation: 7, selected: null, saved: [saved(studio)] });
  await ui.page();
  assert.deepEqual(ui.calls, []);
  await ui.click("studio");
  await ui.click("This computer");
  assert.deepEqual(ui.calls, [["select", studio], ["quickStart", 7]]);
});

test("a failed setup says why, is not repeated by itself and leaves other ways in", async (t) => {
  const ui = await mount(t, { generation: 7, selected: null, saved: [] }, {
    quickStart: () => {
      throw "The disk is full.";
    },
  });
  await ui.page();
  await ui.settle();
  assert.deepEqual(ui.calls, [["quickStart", 7]]);
  assert.match(document.querySelector('[role="alert"]').textContent, /The disk is full/);
  assert.ok(ui.button("Join a network"));
  await ui.click("This computer");
  assert.equal(ui.calls.length, 2);
});

test("a computer that is switched off is not called stopped and does not hold up the others", async (t) => {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here), saved(studio)] }, {
    discover: async (ssh) => {
      if (ssh) throw "The SSH connection failed.";
      return running;
    },
  });
  const { ComputerLabel, computers } = ui.load("@/features/network/computers");
  await ui.render(
    computers({ saved: [saved(studio), saved(here)] }).map((target) =>
      createElement("p", { key: String(target.ssh) }, createElement(ComputerLabel, { target })),
    ),
  );
  const [first, second] = [...document.querySelectorAll("p")].map((row) => row.textContent);
  assert.match(first, /This computer.*Nordic news/);
  assert.match(second, /studio/);
  assert.doesNotMatch(second, /stopped|Nordic news/i);
});

test("a computer is saved only after its peer ID was shown, and a changed ID is shown beside the old one", async (t) => {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, { discover: async () => running });
  const { ConnectComputer } = ui.load("@/features/network/computers");
  for (const known of [[], [saved(studio)]]) {
    await ui.render(createElement(ConnectComputer, { key: known.length, saved: known, close() {} }));
    await ui.type(document.querySelector("form input"), "studio");
    await act(async () =>
      document.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })),
    );
    await ui.settle();
    assert.deepEqual(ui.calls, []);
    assert.match(ui.text(), /found-id/);
    assert.equal(ui.text().includes("saved-id"), known.length > 0);
    await ui.click(known.length ? "Replace and connect" : "Connect");
    assert.deepEqual(ui.calls.splice(0), [["save", saved(studio, "found-id")]]);
  }
});

test("editing the address after finding a peer needs a new search before connecting", async (t) => {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, { discover: async () => running });
  const { ConnectComputer } = ui.load("@/features/network/computers");
  await ui.render(createElement(ConnectComputer, { saved: [], close() {} }));
  const field = document.querySelector("form input");
  await ui.type(field, "studio");
  await act(async () =>
    document.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })),
  );
  await ui.settle();
  await ui.type(field, "other");
  assert.doesNotMatch(ui.text(), /found-id/);
  assert.ok(![...document.querySelectorAll("button")].some((el) => el.textContent === "Connect"));
});

test("updating and deleting this computer’s peer each need their own confirmation, and nothing is set up afterwards", async (t) => {
  let finishUpdate;
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, {
    peerAction: () => new Promise((resolve) => (finishUpdate = resolve)),
  });
  await ui.page("update-peer");
  await ui.click("Update peer");
  assert.deepEqual(ui.calls.splice(0), [["peerAction", "update", 7]]);
  await ui.page("local-stopped");
  assert.ok(!ui.button("Start peer"));
  await act(async () => finishUpdate({ generation: 8, saved: [], selected: here }));
  await ui.settle();

  await ui.click("Delete this computer’s peer");
  assert.match(ui.text(), /Nordic news.*saved-id.*fleet secret.*2 standard WARC files.*\/private\/archive/);
  await ui.click("Cancel");
  assert.deepEqual(ui.calls, []);
  await ui.click("Delete this computer’s peer");
  await ui.click("Delete peer");
  assert.deepEqual(ui.calls, [["delete", "reviewed", 7]]);
  assert.equal(ui.session.autoOpen.get(), false);
});

test("forgetting a computer that cannot be reached is confirmed first and never offered for this one", async (t) => {
  const ui = await mount(t, { generation: 7, selected: studio, saved: [saved(here), saved(studio)] });
  await ui.page("ssh-error", { error: "The SSH connection failed." });
  assert.ok(!ui.button("Start peer"));
  await ui.click("Forget studio");
  assert.deepEqual(ui.calls, []);
  await act(async () => [...document.querySelectorAll('[role="dialog"] button')].find((el) => el.textContent === "Forget").click());
  await ui.settle();
  assert.deepEqual(ui.calls, [["forget", saved(studio)]]);

  const local = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, { discover: async () => running });
  await local.page("local-error", { error: "The peer did not answer." });
  assert.ok(!local.button("Forget"));
});

test("a saved peer that no longer exists can be set up again without joining anything", async (t) => {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] });
  ui.session.autoOpen.set(false);
  await ui.page("local-error", { error: "The peer changed." });
  await ui.click("Set up this computer");
  assert.deepEqual(ui.calls, [["forget", saved(here)]]);
  assert.equal(ui.session.autoOpen.get(), true);
});
