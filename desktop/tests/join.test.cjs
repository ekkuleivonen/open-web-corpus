const assert = require("node:assert/strict");
const { test } = require("node:test");
const { act, createElement, useState } = require("react");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");

const { createStore } = loader({})("@/lib/store");
const recommended = { cpu_millicores: 500, memory_bytes: 1024, disk_bytes: 2048 };

function mount(t, { solo = true, computers = [], review = async () => assert.fail("nothing to review"), finish } = {}) {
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
  const marked = [];
  const joiningIn = createStore(null);
  const status = {
    generation: 3,
    ssh: null,
    network: solo ? null : "Old network",
    peer: { peerId: "me", networkId: "solo", fleetId: "mine", fleetIds: { me: "mine" }, removed: [], neighbours: {}, solo },
  };
  const load = loader({
    "./resizable": {},
    "./reports": {},
    "@/app/session": { autoOpen: createStore(true), joiningIn },
    "@/features/computers/list": { useComputers: () => ({ computers }) },
    "@/features/computers/parts": { Row: ({ label, children }) => createElement("p", null, label, " ", children) },
    "@/features/network/contribution": { confirmedLimits: (_limits, { disk_bytes }) => ({ disk_bytes }) },
    "@/features/network/invitations": { InviteSomeone: () => null },
    "@/features/network/queries": {
      useChangeConnection: () => {
        const [error, setError] = useState(null);
        const mutate = (change, { onSuccess } = {}) => void change().then(onSuccess, setError);
        return { isPending: false, error, reset() {}, mutate };
      },
    },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: status, dataUpdatedAt: 0 }) },
    "@tanstack/react-query": { useQuery: () => ({}) },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
    "@/lib/control": {
      control: {
        reviewSetup: async (input) => {
          reviewed.push(input);
          return review(input);
        },
        finishSetup: async (...args) => {
          finished.push(args);
          return finish ? finish() : { generation: 4 };
        },
        markComputers: async (...args) => void marked.push(args),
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
  return { show, click, paste, reviewed, finished, marked, joiningIn, text: () => document.body.textContent };
}

const joining = async () => ({
  action: "network",
  name: "Nordic news",
  fingerprint: "abc",
  recommended,
  replaces: null,
  moves: { archiveFiles: 1, archiveBytes: 10 },
});

const computer = (name, state, ssh = name) => ({ name, state, ssh, peerId: `${name}-id`, here: false, mine: true });

test("joining says who can use the pages, and every computer that can follow is asked to move", async (t) => {
  const ui = mount(t, {
    solo: false,
    review: joining,
    computers: [
      { ...computer("this", "running", null), here: true },
      computer("studio", "running"),
      computer("garage", "offline"),
      computer("tablet", "running", null),
      { ...computer("stranger", "offline"), mine: false },
    ],
  });
  await act(async () => ui.joiningIn.set(3));
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  assert.deepEqual(ui.reviewed, [{ source: { paste: "invitation" } }]);
  assert.match(ui.text(), /store and search your pages/);
  const rows = [...document.querySelectorAll("dl p")].map((row) => row.textContent);
  assert.equal(rows.length, 4);
  assert.match(rows[0], /studio/);
  assert.match(rows[1], /garage/);
  assert.match(rows[2], /tablet/);
  assert.doesNotMatch(ui.text(), /stranger/);
  assert.deepEqual([ui.finished, ui.marked], [[], []]);
  await ui.click("Join");
  assert.deepEqual(ui.marked, [["studio-id", "move"], ["garage-id", "move"]]);
  assert.deepEqual(ui.finished[0].slice(1), ["abc", {}, false, 3, false]);
  assert.equal(ui.joiningIn.get(), null);
});

test("a newer invitation to the same network adds contacts and moves no computer", async (t) => {
  const ui = mount(t, {
    solo: false,
    review: async () => ({ action: "contacts", name: "Old network", fingerprint: "abc", recommended, replaces: null }),
    computers: [computer("studio", "running")],
  });
  await act(async () => ui.joiningIn.set(3));
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  assert.match(ui.text(), /already in Old network/);
  assert.doesNotMatch(ui.text(), /studio|store and search your pages/);
  await ui.click("Add contacts");
  assert.deepEqual(ui.marked, []);
  assert.deepEqual(ui.finished[0].slice(1), ["abc", {}, false, 3, false]);
  assert.equal(ui.joiningIn.get(), null);
});

test("pages only this computer has are deleted by a move only after a second yes", async (t) => {
  const ui = mount(t, {
    solo: false,
    review: joining,
    finish: () => {
      throw "Pages from 1 site (news.test) have no confirmed copy elsewhere. Nothing was deleted. Add --discard to delete them.";
    },
  });
  await act(async () => ui.joiningIn.set(3));
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  await ui.click("Join");
  assert.match(ui.text(), /1 site \(news.test\).*Nothing was deleted/);
  assert.doesNotMatch(ui.text(), /--discard/);
  await ui.click("Wait");
  await ui.click("Delete anyway");
  assert.deepEqual(ui.finished.map((args) => args.at(-1)), [false, false, true]);
});

test("when joining fails, no computer is left waiting to move", async (t) => {
  const ui = mount(t, {
    solo: false,
    review: joining,
    computers: [computer("studio", "running")],
    finish: () => {
      throw "The disk is full.";
    },
  });
  await act(async () => ui.joiningIn.set(3));
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  await ui.paste(document.querySelector("input"), "invitation");
  await ui.click("Join");
  assert.deepEqual(ui.marked, [["studio-id", "move"], ["studio-id", null]]);
  assert.equal(ui.joiningIn.get(), 3);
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

test("pasting a wrapped multi-line invitation sends all lines to review", async (t) => {
  const ui = mount(t, { review: joining });
  await ui.show("@/features/network/network-screen", "NetworkScreen");
  const wrapped = "owc3lineone\r\n  linetwo \n\tlinethree\n";
  await ui.paste(document.querySelector("input"), wrapped);
  assert.deepEqual(ui.reviewed, [{ source: { paste: wrapped } }]);
  assert.match(ui.text(), /Join Nordic news\?/);
});
