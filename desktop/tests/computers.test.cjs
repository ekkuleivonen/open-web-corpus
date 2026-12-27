const assert = require("node:assert/strict");
const { test } = require("node:test");
const { act, createElement } = require("react");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");

const here = { ssh: null, data: null };
const studio = { ssh: "studio", data: null };
const saved = (target, peerId = "saved-id") => ({ target, peerId });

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
    FormData: window.FormData,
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
  const record = (name, next = () => choices) => async (...args) => {
    calls.push([name, ...args]);
    return next(...args);
  };
  const quiet = {
    sshHosts: async () => [],
    olderData: async () => [],
    reviewDelete: async () => ({ archiveBytes: 512, fingerprint: "reviewed" }),
  };
  const control = new Proxy(
    { ...quiet, ...Object.fromEntries(Object.entries(overrides).map(([name, next]) => [name, record(name, next)])) },
    { get: (known, name) => known[name] ?? record(name) },
  );
  const { createStore } = loader({})("@/lib/store");
  const session = { autoOpen: createStore(true), inviting: createStore(false) };
  const modules = {
    "./resizable": {},
    "@/app/session": session,
    "@/app/research": { useOptionalResearch: () => null },
    "@/lib/control": { control },
    "@/components/ui/button": loader({})("@/components/ui/button"),
    "@tauri-apps/api/event": { listen: async () => () => {} },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
  };
  const load = loader(modules);
  modules["@/features/computers/list"] = load("@/features/computers/list");
  modules["@/features/network/queries"] = load("@/features/network/queries");
  client.setQueryData(["connections"], choices);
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
  const submit = async () => {
    await act(async () =>
      document.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })),
    );
    await settle();
  };
  return { calls, submit, session, load, render, page, button, click, type, settle, text: () => document.body.textContent };
}

test("with nothing selected the app opens this computer’s peer, or sets one up if there is none", async (t) => {
  const known = await mount(t, { generation: 7, selected: null, saved: [saved(studio), saved(here)] });
  await known.page();
  assert.deepEqual(known.calls, [["selectConnection", here]]);

  const fresh = await mount(t, { generation: 7, selected: null, saved: [] });
  await fresh.page();
  assert.deepEqual(fresh.calls, [["quickStart", 7]]);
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
  await ui.click("Set it up");
  assert.equal(ui.calls.length, 2);
  await ui.click("I have an invitation");
  assert.ok(document.querySelector('input[aria-label="Paste invitation"]'));
});

test("an address can be typed the way people write it, or pasted as a whole ssh command", () => {
  const { parseAddress } = loader({ "@/lib/control": {} })("@/features/computers/list");
  for (const [text, address] of [
    [" studio ", "studio"],
    ["alice@my-server", "alice@my-server"],
    ["alice@my-server:22", "alice@my-server"],
    ["alice@my-server:2201", "ssh://alice@my-server:2201"],
    ["ssh -p 2201 alice@10.0.0.5", "ssh://alice@10.0.0.5:2201"],
    ["ssh -A -p2201 alice@10.0.0.5", "ssh://alice@10.0.0.5:2201"],
    ["ssh alice@10.0.0.5 -p 2201", "ssh://alice@10.0.0.5:2201"],
    ["ssh://alice@10.0.0.5:2201/", "ssh://alice@10.0.0.5:2201"],
    ["", ""],
  ])
    assert.equal(parseAddress(text), address, text);
});

const review = (changes = {}) => ({
  computer: { ssh: "studio", hostname: "studio", installed: false },
  cores: 4,
  storageMb: 8000,
  preparation: "install",
  peer: null,
  direction: "here",
  ...changes,
});
const added = { generation: 7, selected: here, saved: [saved(here), saved(studio, "studio-id")] };

async function adding(t, overrides, props = {}) {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, overrides);
  const { AddComputer } = ui.load("@/features/computers/add");
  await ui.render(createElement(AddComputer, { address: "studio", network: "Home", others: [], close() {}, ...props }));
  return ui;
}

async function inviting(t, peer, overrides = {}) {
  const ui = await mount(t, { generation: 7, selected: here, saved: [saved(here)] }, {
    suggestedNetworkName: () => "Alice’s network",
    reviewSetup: () => ({ fingerprint: "reviewed" }),
    finishSetup: () => added,
    networkInvitation: () => "ticket",
    ...overrides,
  });
  const written = [];
  global.ClipboardItem = class {
    constructor(data) {
      this.data = data;
    }
  };
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: {
      clipboard: { write: async ([item]) => written.push(await (await item.data["text/plain"]).text()) },
    },
  });
  const { InviteDialog } = ui.load("@/features/network/invitations");
  ui.session.inviting.set(true);
  await ui.render(createElement(InviteDialog, { peer: { networkId: "abc", ...peer }, network: "My corpus", generation: 7 }));
  return { ...ui, written };
}

test("the first invitation from solo mode creates the network with the chosen name, only once it is copied", async (t) => {
  const ui = await inviting(t, { solo: true });
  const field = document.querySelector("input");
  assert.equal(field.value, "Alice’s network");
  assert.match(ui.text(), /People you invite will see/);
  assert.deepEqual(ui.calls.map(([name]) => name), ["suggestedNetworkName"]);
  await ui.type(field, "Nordic news");
  await ui.submit();
  const input = { source: { create: "Nordic news" } };
  assert.deepEqual(ui.calls.slice(1), [
    ["reviewSetup", input],
    ["finishSetup", input, "reviewed", {}, false, 7],
    ["networkInvitation", null],
  ]);
  assert.deepEqual(ui.written, ["ticket"]);
  assert.ok(ui.button("Copied"));
});

test("the only peer can rename its network while inviting, and changing the name again needs a new copy", async (t) => {
  const ui = await inviting(t, { canRename: true });
  const field = document.querySelector("input");
  assert.equal(field.value, "My corpus");
  await ui.type(field, " Nordic news ");
  await ui.submit();
  assert.deepEqual(ui.calls, [["networkInvitation", "Nordic news"]]);
  assert.ok(ui.button("Copied"));
  await ui.type(field, "Nordic");
  assert.ok(ui.button("Copy invitation"));
});

test("once someone has joined the name is shown and not sent, and a failed invitation says why", async (t) => {
  const ui = await inviting(t, { canRename: false }, {
    networkInvitation: () => {
      throw "The peer did not answer.";
    },
  });
  assert.equal(document.querySelector("input"), null);
  assert.match(ui.text(), /My corpus/);
  await ui.submit();
  assert.deepEqual(ui.calls, [["networkInvitation", null]]);
  assert.match(document.querySelector('[role="alert"]').textContent, /did not answer/);
  assert.ok(ui.button("Copy invitation"));
});

test("adding a computer from solo mode needs a visible, editable network name", async (t) => {
  for (const suggestion of ["Alice’s network", ""]) {
    const check = review({ suggestedName: suggestion });
    const ui = await adding(t, {
      signIn: () => ({ state: "ready" }),
      reviewComputer: () => check,
      addComputer: () => added,
    });
    const field = document.querySelector("input");
    assert.equal(field.value, suggestion);
    assert.match(ui.text(), /People you invite will see/);
    assert.equal(ui.button("Add").disabled, !suggestion);
    assert.equal(ui.calls.some(([name]) => name === "addComputer"), false);
    await ui.type(field, "Nordic news");
    await ui.click("Add");
    assert.deepEqual(ui.calls.at(-1), ["addComputer", "studio", { ...check, networkName: "Nordic news" }, null]);
  }
});

test("a new computer is trusted and signed in to by the person, and added only after a last look", async (t) => {
  const answers = [
    { state: "trust", key: "SHA256:abc" },
    { state: "password", wrong: false },
    { state: "password", wrong: true },
    { state: "ready" },
  ];
  const ui = await adding(t, {
    signIn: () => answers.shift(),
    reviewComputer: () => review(),
    addComputer: () => added,
  });
  assert.match(ui.text(), /SHA256:abc/);
  await ui.click("Trust it");
  for (const password of ["nope", "right"]) {
    await ui.type(document.querySelector('input[type="password"]'), password);
    await ui.submit();
  }
  assert.deepEqual(ui.calls, [
    ["signIn", "studio", null, null],
    ["signIn", "studio", "SHA256:abc", null],
    ["signIn", "studio", "SHA256:abc", "nope"],
    ["signIn", "studio", "SHA256:abc", "right"],
    ["reviewComputer", "studio"],
  ]);
  await ui.click("Add");
  assert.deepEqual(ui.calls.at(-1), ["addComputer", "studio", review(), null]);
});

test("moving a computer deletes pages only it has after a second yes", async (t) => {
  const ui = await adding(t, {
    signIn: () => ({ state: "ready" }),
    reviewComputer: () => review(),
    addComputer: (_ssh, { discard }) => {
      if (!discard) throw "OWC couldn’t join there: Pages from 1 site (news.test) have no confirmed copy elsewhere. Nothing was deleted. Add --discard to delete them.";
      return added;
    },
  });
  await ui.click("Add");
  assert.match(ui.text(), /1 site \(news.test\)/);
  assert.doesNotMatch(ui.text(), /--discard/);
  await ui.click("Wait");
  assert.deepEqual(ui.calls.at(-1), ["addComputer", "studio", review(), null]);
  await ui.click("Delete anyway");
  assert.deepEqual(ui.calls.at(-1), ["addComputer", "studio", { ...review(), discard: true }, null]);
});

test("only two shared networks lead to a question, and the other computers follow the answer", async (t) => {
  const asked = review({ direction: "ask", preparation: "ready", peer: { name: "Nordic news", state: "running" } });
  const others = [
    { ssh: "garage", peerId: "garage-id" },
    { ssh: null, peerId: "tablet-id" },
  ];
  for (const fails of [false, true]) {
    const ui = await adding(t, {
      signIn: () => ({ state: "ready" }),
      reviewComputer: () => asked,
      addComputer: () => {
        if (fails) throw "The connection was lost.";
        return added;
      },
    }, { others });
    assert.equal(document.querySelectorAll('input[type="radio"]').length, 2);
    await act(async () => document.querySelectorAll('input[type="radio"]')[1].click());
    await ui.click("Continue");
    const calls = ui.calls.slice(2);
    assert.deepEqual(calls[0], ["markComputers", "garage-id", "move"]);
    assert.deepEqual(calls[1], ["addComputer", "studio", asked, "theirs"]);
    assert.deepEqual(calls.slice(2), fails ? [["markComputers", "garage-id", null]] : []);
  }
});

const computer = (changes = {}) => ({
  name: "studio", ssh: "studio", peerId: "studio-id", state: "running", mine: true, here: false, pending: null, ...changes,
});

test("only this computer shows the connected peer’s live memory for fetching", async (t) => {
  const ui = await mount(t, added);
  const { ComputerDialog } = ui.load("@/features/computers/details");
  const fetchMemory = { availableBytes: (768 << 20) - 1, neededBytes: 768 << 20, enough: false };
  const show = (here) => ui.render(createElement(ComputerDialog, {
    computer: computer({ here }),
    status: { peer: { fetchMemory } },
    close() {},
  }));
  await show(true);
  assert.match(ui.text(), /FetchingWaiting for memory \(768 MiB needed, 767 MiB offered\)/);
  await show(false);
  assert.doesNotMatch(ui.text(), /Waiting for memory/);
});

async function removing(t, changes, overrides = {}) {
  const ui = await mount(t, added, overrides);
  const { RemoveComputer } = ui.load("@/features/computers/details");
  await ui.render(createElement(RemoveComputer, { computer: computer(changes), close() {} }));
  assert.deepEqual(ui.calls, []);
  await ui.click("Remove");
  return ui;
}

test("pages without another copy are deleted only after a second yes", async (t) => {
  const ui = await removing(t, {}, {
    removeComputer: (_peer, _ssh, discard) => {
      if (!discard) throw "Pages from 1 site (news.test) have no confirmed copy elsewhere. Nothing was deleted. Add --discard to delete them.";
      return added;
    },
  });
  assert.deepEqual(ui.calls, [["removeComputer", "studio-id", "studio", false]]);
  assert.match(ui.text(), /1 site \(news.test\)/);
  assert.doesNotMatch(ui.text(), /--discard/);
  await ui.click("Wait");
  assert.deepEqual(ui.calls.at(-1), ["removeComputer", "studio-id", "studio", false]);
  await ui.click("Delete anyway");
  assert.deepEqual(ui.calls.at(-1), ["removeComputer", "studio-id", "studio", true]);
});

test("a computer that is off leaves now and is reset when it is back", async (t) => {
  const ui = await removing(t, { state: "offline" });
  assert.deepEqual(ui.calls, [
    ["markComputers", "studio-id", "remove"],
    ["removeComputer", "studio-id", null, false],
  ]);
});

test("a computer that was off moves by itself once it answers, and stays waiting while it does not", async (t) => {
  let on = false;
  const waiting = { ...added, saved: [saved(here), { ...saved(studio, "old-id"), pending: "move" }] };
  const ui = await mount(t, waiting, {
    reviewComputer: () => {
      if (!on) throw "The connection was lost.";
      return review({ direction: "ask" });
    },
    addComputer: () => added,
  });
  const { useWaitingComputers } = ui.load("@/features/computers/waiting");
  const Waiting = () => useWaitingComputers();
  await ui.render(createElement(Waiting, { key: "off" }));
  assert.deepEqual(ui.calls, [["reviewComputer", "studio"]]);
  on = true;
  await ui.render(createElement(Waiting, { key: "on" }));
  assert.deepEqual(ui.calls.slice(1), [
    ["reviewComputer", "studio"],
    ["addComputer", "studio", review({ direction: "ask" }), "mine"],
  ]);
});

test("a computer that has the only copy of a page waits for the person instead of trying again", async (t) => {
  const moving = { ...added, saved: [saved(here), { ...saved(studio, "studio-id"), pending: "move" }] };
  const ui = await mount(t, moving, {
    reviewComputer: () => review(),
    addComputer: (_ssh, { discard }) => {
      if (!discard) throw "OWC couldn’t join there: Pages from 1 site (news.test) have no confirmed copy elsewhere. Nothing was deleted. Add --discard to delete them.";
      return added;
    },
  });
  const { useWaitingComputers } = ui.load("@/features/computers/waiting");
  const { ComputerDialog } = ui.load("@/features/computers/details");
  const Studio = () => {
    useWaitingComputers();
    return createElement(ComputerDialog, {
      computer: computer({ pending: "move" }), only: false, status: {}, member: {}, close() {},
    });
  };
  const adds = () => ui.calls.filter(([name]) => name === "addComputer").map(([, , { discard }]) => !!discard);
  await ui.render(createElement(Studio));
  assert.match(ui.text(), /only copy of some pages.*1 site \(news.test\)/);
  assert.doesNotMatch(ui.text(), /--discard|when it’s back/);
  await ui.render(createElement(Studio, { key: "again" }));
  assert.deepEqual(adds(), [false]);
  await ui.click("Wait");
  assert.deepEqual(adds(), [false, false]);
  await ui.click("Delete anyway");
  assert.deepEqual(adds(), [false, false, true]);
  assert.doesNotMatch(ui.text(), /news.test/);
});

test("a stopped peer with an interrupted deletion waits for a fresh decision", async (t) => {
  const choices = { generation: 7, selected: here, saved: [saved(here)] };
  const interrupted = "This peer was being deleted when OWC stopped. To keep a restored copy, remove /peer/deleting. It holds 1 standard WARC file.";
  const ui = await mount(t, choices, {
    reviewDelete: () => ({ interrupted, fingerprint: "marked" }),
  });
  await ui.page("local-stopped");
  assert.match(ui.text(), /restored copy.*1 standard WARC file/);
  assert.deepEqual(ui.calls.map(([action]) => action), ["reviewDelete"]);
  assert.ok(!ui.button("Start it"));
  await ui.click("Finish deleting");
  assert.deepEqual(ui.calls.at(-1), ["deletePeer", "marked", false]);
});

test("this computer hands over to another fleet before deletion and shows the sites at risk", async (t) => {
  const choices = { generation: 7, selected: here, saved: [saved(here)] };
  const ui = await mount(t, choices, {
    deletePeer: (_fingerprint, discard) => {
      if (!discard) throw "The only copies of pages from 21 sites (news.test and 20 more) are in /saved. Nothing was deleted. Add --discard to delete them.";
      return choices;
    },
  });
  const { DeletePeer } = ui.load("@/features/network/setup");
  await ui.render(createElement(DeletePeer, { close() {} }));
  assert.match(ui.text(), /crawl list and saved views/);
  await ui.click("Delete peer");
  assert.deepEqual(ui.calls.at(-1), ["deletePeer", "reviewed", false]);
  assert.match(ui.text(), /21 sites .*news.test and 20 more.*\/saved/);
  assert.doesNotMatch(ui.text(), /--discard/);
  await ui.click("Wait");
  assert.deepEqual(ui.calls.at(-1), ["deletePeer", "reviewed", false]);
  await ui.click("Delete anyway");
  assert.deepEqual(ui.calls.at(-1), ["deletePeer", "reviewed", true]);
});

test("cancelling while pages are being copied stops the removal command", async (t) => {
  let stop;
  const ui = await removing(t, {}, {
    removeComputer: () => new Promise((_, reject) => { stop = reject; }),
    cancelRemoval: () => stop("Cancelled."),
  });
  await ui.click("Cancel");
  assert.deepEqual(ui.calls.at(-1), ["cancelRemoval", "studio-id"]);
  assert.ok(ui.button("Remove"));
});

test("waiting computers never pull a solo or locked local peer into another network", async (t) => {
  const waitingChoices = { ...added, saved: [saved(here), { ...saved(studio, "old-id"), pending: "move" }] };
  for (const peer of [
    { solo: true, lock: null, browser: null },
    {
      solo: false,
      lock: { reason: "removedFromNetwork", title: "Removed from the network", advice: "Join again or start afresh." },
      browser: null,
    },
  ]) {
    const calls = [];
    const { window } = new JSDOM("<main></main>", { pretendToBeVisual: true });
    Object.assign(global, { window, document: window.document, IS_REACT_ACT_ENVIRONMENT: true });
    const { createRoot } = require("react-dom/client");
    const { QueryClient, QueryClientProvider } = require("@tanstack/react-query");
    const client = new QueryClient();
    const root = createRoot(document.querySelector("main"));
    t.after(async () => {
      await act(async () => root.unmount());
      client.clear();
      window.close();
    });
    const control = {
      reviewComputer: async (ssh) => {
        calls.push(["reviewComputer", ssh]);
        return review({ direction: "there" });
      },
      addComputer: async (ssh) => {
        calls.push(["addComputer", ssh]);
        return added;
      },
    };
    const load = loader({
      "@/lib/control": { control },
    });
    client.setQueryData(["connections"], waitingChoices);
    const { useWaitingComputers } = load("@/features/computers/waiting");
    const Waiting = () => useWaitingComputers(peer);
    await act(async () => root.render(createElement(QueryClientProvider, { client }, createElement(Waiting))));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    assert.deepEqual(calls, []);
  }
});
