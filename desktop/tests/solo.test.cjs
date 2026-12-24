const assert = require("node:assert/strict");
const { test } = require("node:test");
const { act, createElement } = require("react");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");

const { createStore } = loader({})("@/lib/store");
const recommended = { cpu_millicores: 500, memory_bytes: 1024, disk_bytes: 2048 };

function mount(t, { ssh = null, solo = true, review = async () => assert.fail("nothing to review") } = {}) {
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
  const reviewed = [];
  const finished = [];
  const opened = [];
  const completed = [];
  const joiningIn = createStore(null);
  const status = {
    generation: 3,
    ssh,
    network: solo ? null : "Old network",
    peer: { peerId: "me", networkId: "solo", fleetId: "mine", fleetIds: { me: "mine" }, removed: [], neighbours: {}, solo },
  };
  const load = loader({
    "./resizable": {},
    "./reports": {},
    "@/app/research": { useOptionalResearch: () => ({ openOperational: (view) => opened.push(view) }) },
    "@/app/session": { completedSetup: { set: (value) => completed.push(value) }, autoOpen: createStore(true), joiningIn },
    "@/features/network/contribution": {
      ContributionReview: () => null,
      confirmedLimits: (_limits, { disk_bytes }) => ({ disk_bytes }),
    },
    "@/features/network/invitations": { InviteSomeone: () => null, Invitations: () => null },
    "@/features/network/queries": {
      useChangeConnection: () => ({ isPending: false, reset() {}, mutate: (change) => void change() }),
    },
    "@/features/peer/browser-sandbox": { BrowserSandboxBanner: () => null, useBrowserSandbox: () => ({}) },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: status, dataUpdatedAt: 0 }) },
    "./queries": { useStatus: () => ({ isSuccess: true, data: status, dataUpdatedAt: 0 }) },
    "./details": { Details: () => null, PeerLabel: () => null, Rename: () => null },
    "./fleet": {
      fleetKey: () => ["fleet"],
      inspection: () => ({ queryKey: ["fleet"] }),
      inspectionState: () => "unknown",
      members: () => ["me"],
      useKnownPeers: () => () => undefined,
    },
    "./peer-action": { RunPeerAction: require("react").createContext(() => {}) },
    "./remote": { RemoteControls: () => null },
    "@tanstack/react-query": {
      useIsMutating: () => 0,
      useMutation: () => ({ mutate() {} }),
      useQuery: () => ({}),
      useQueryClient: () => ({}),
    },
    "@tanstack/react-router": { useNavigate: () => () => {} },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
    "@/lib/control": {
      control: {
        reviewSetup: async (input) => {
          reviewed.push(input);
          return review(input);
        },
        finishSetup: async (...args) => {
          finished.push(args);
          return { generation: 4 };
        },
      },
    },
  });
  const click = (label) =>
    act(async () => {
      const button = [...document.querySelectorAll("button")].find((el) => el.textContent.trim().startsWith(label));
      assert.ok(button, `missing button: ${label}`);
      button.click();
    });
  const paste = (target, text) =>
    act(async () => {
      const event = new window.Event("paste", { bubbles: true, cancelable: true });
      event.clipboardData = { getData: () => text };
      target.dispatchEvent(event);
      return event;
    });
  const show = (id, name) => act(async () => root.render(createElement(load(id)[name])));
  return { show, click, paste, reviewed, finished, opened, completed, joiningIn, text: () => document.body.textContent };
}

const joining = async () => ({
  action: "network",
  name: "Nordic news",
  fingerprint: "abc",
  recommended,
  replaces: null,
  migratesSolo: { archiveFiles: 1, archiveBytes: 10 },
});

test("a solo peer joins from Network after a review that says others may store its captures", async (t) => {
  const ui = mount(t, { review: joining });
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  assert.deepEqual(ui.reviewed, [{ source: { paste: "invitation" }, recovery: undefined }]);
  assert.match(ui.text(), /other peers may store/);
  assert.ok(![...document.querySelectorAll("button")].some((el) => el.textContent === "Start your own network"));
  assert.equal(ui.finished.length, 0);
  await ui.click("Join network");
  assert.equal(ui.finished.length, 1);
  assert.deepEqual(ui.finished[0].slice(1), ["abc", { disk_bytes: 2048 }, false, 3]);
  assert.equal(ui.completed[0].action, "network");
});

test("leaving the review or pasting something else leaves the solo peer as it was", async (t) => {
  let answer = joining;
  const ui = mount(t, { review: (input) => answer(input) });
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  await ui.click("Back");
  assert.ok(document.querySelector("input"));
  answer = async () => {
    throw "This is not an invitation.";
  };
  await ui.paste(document.querySelector("input"), "shopping list");
  assert.equal(document.querySelector('[role="alert"]').textContent, "This is not an invitation.");
  assert.equal(ui.finished.length, 0);
});

test("the invitation box leaves pastes into other fields alone", async (t) => {
  const ui = mount(t, { review: joining });
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  const other = document.createElement("input");
  document.body.append(other);
  await ui.paste(other, "a new name");
  assert.equal(ui.reviewed.length, 0);
  await ui.paste(document.body, "invitation");
  assert.equal(ui.reviewed.length, 1);
});

test("adding a computer from solo mode starts a network first and then offers the invitation", async (t) => {
  const ui = mount(t, {
    review: async ({ source }) => ({ action: "promote", name: source.create, fingerprint: "def", recommended, replaces: null }),
  });
  await ui.show("@/features/peer/peer-screen", "PeerScreen");
  await ui.click("Add another computer");
  await ui.click("Join that network");
  assert.deepEqual(ui.opened, ["network"]);
  assert.ok(document.querySelector("input").value);
  await ui.click("Review network");
  assert.equal(ui.finished.length, 0);
  await ui.click("Start network");
  assert.equal(ui.finished.length, 1);
  assert.deepEqual(ui.completed, [{ generation: 4, action: "promote", addComputer: true }]);
});

test("a remote solo peer is not offered setup from this computer", async (t) => {
  const ui = mount(t, { ssh: "vps" });
  for (const [id, name] of [
    ["@/features/network/network-screen", "NetworkScreen"],
    ["@/features/peer/peer-screen", "PeerScreen"],
  ]) {
    await ui.show(id, name);
    assert.match(ui.text(), /vps/);
    assert.equal(document.querySelector("main button, main input"), null);
  }
});

test("joining another network from Network deletes the old peer only after a review that names it", async (t) => {
  const replaces = {
    kind: "peer", network: "Old network", peerId: "me", olderFolder: null,
    archiveFiles: 2, archiveBytes: 512, archiveFolder: "/private/archive",
  };
  const ui = mount(t, { solo: false, review: async () => ({ ...(await joining()), migratesSolo: null, replaces }) });
  await act(async () => ui.joiningIn.set(3));
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  assert.match(ui.text(), /Old network/);
  assert.match(ui.text(), /\/private\/archive/);
  await ui.click("Back");
  assert.equal(ui.finished.length, 0);
  await ui.paste(document.querySelector("input"), "invitation");
  await ui.click("Delete and join network");
  assert.deepEqual(ui.finished[0].slice(1), ["abc", { disk_bytes: 2048 }, true, 3]);
  await ui.click("Back");
  await ui.click("Back");
  assert.equal(ui.joiningIn.get(), null);
});
