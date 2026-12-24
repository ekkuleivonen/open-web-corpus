const assert = require("node:assert/strict");
const { test } = require("node:test");
const { act, createElement } = require("react");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");

function setupDom(t) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  let clipboardCalls = 0;
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async () => {
        clipboardCalls += 1;
      },
    },
  });
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: window.navigator,
  });
  const { createRoot } = require("react-dom/client");
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
    delete global.navigator;
  });
  return { root, clipboardCalls: () => clipboardCalls };
}

function dialogStubs() {
  return {
    Dialog: ({ open, onOpenChange, children }) =>
      open
        ? createElement(
            "div",
            { "data-dialog": "open" },
            createElement("button", { type: "button", onClick: () => onOpenChange(false) }, "Close dialog"),
            children,
          )
        : null,
    DialogContent: ({ children }) => createElement("div", null, children),
    DialogDescription: ({ children }) => createElement("p", null, children),
    DialogHeader: ({ children }) => createElement("div", null, children),
    DialogTitle: ({ children }) => createElement("h2", null, children),
  };
}

const localStatus = {
  generation: 1,
  ssh: null,
  confirm: null,
  network: "Nordic news",
  peer: {
    networkId: "net",
    fleetId: "fleet",
    fleetIds: { peer: "fleet" },
    removed: [],
    contribution: {},
    neighbours: {},
    peerId: "peer",
    activeCrawls: 0,
    boardPeers: 1,
  },
};

const clickButton = (label) =>
  act(async () => {
    const button = [...document.querySelectorAll("button")].find(
      (el) => el.textContent.trim() === label || el.textContent.trim().startsWith(label),
    );
    assert.ok(button, `missing button: ${label}`);
    button.click();
  });

test("Add another computer warns with glossary terms, copies via Rust with countdown, survives close, and clears on Clear now", async (t) => {
  const { root, clipboardCalls } = setupDom(t);
  let active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
  let copyCalls = 0;
  let clearCalls = 0;
  let statusCalls = 0;
  let onClipboardEvent = () => {};

  const { Invitations } = loader({
    "@/components/ui/dialog": dialogStubs(),
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => null },
    "@tauri-apps/api/event": {
      listen: async (name, handler) => {
        assert.equal(name, "private-clipboard");
        onClipboardEvent = (payload) => handler({ payload });
        return () => {};
      },
    },
    "@/lib/control": {
      control: {
        copyPrivateInvitation: async () => {
          copyCalls += 1;
          active = { active: true, remainingMs: 90_000, ttlMs: 90_000, clearError: null };
          return active;
        },
        clearPrivateInvitation: async () => {
          clearCalls += 1;
          active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
          return "cleared";
        },
        privateInvitationStatus: async () => {
          statusCalls += 1;
          return active;
        },
        savePrivateFile: async () => false,
      },
    },
  })("@/features/network/invitations");

  await act(async () => root.render(createElement(Invitations, { status: localStatus })));
  await clickButton("Add another computer");

  const dialog = document.querySelector('[data-dialog="open"]');
  assert.ok(dialog);
  const text = dialog.textContent;
  assert.match(text, /fleet invitation.*fleet secret/i);
  assert.match(text, /Never publish it/i);
  assert.ok(text.indexOf("fleet secret") < text.indexOf("Copy private invitation"));
  assert.match(text, /Save private invitation…/);
  assert.match(text, /SSH…/);
  assert.doesNotMatch(text, /Clear now/);

  await clickButton("Copy private invitation");
  assert.equal(copyCalls, 1);
  assert.equal(clipboardCalls(), 0);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /90 s.*Clear now|89 s.*Clear now/);

  await clickButton("Close dialog");
  assert.ok(document.querySelector('[data-dialog="open"]') === null);
  assert.equal(clearCalls, 0);

  active = { active: true, remainingMs: 42_000, ttlMs: 90_000, clearError: null };
  await clickButton("Add another computer");
  assert.ok(statusCalls >= 2);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /42 s.*Clear now|41 s.*Clear now/);

  await clickButton("Clear now");
  assert.equal(clearCalls, 1);
  assert.doesNotMatch(document.querySelector('[data-dialog="open"]').textContent, /Clear now/);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /Clipboard cleared\./);

  await clickButton("Copy private invitation");
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /Clear now/);
  await act(async () => {
    onClipboardEvent({ active: false, remainingMs: 0, ttlMs: 90_000, clearError: null });
  });
  assert.doesNotMatch(document.querySelector('[data-dialog="open"]').textContent, /Clear now/);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /Clipboard cleared\./);
});

test("clipboard backend failure reports an error without falling back to navigator.clipboard or starting a countdown", async (t) => {
  const { root, clipboardCalls } = setupDom(t);
  const { Invitations } = loader({
    "@/components/ui/dialog": dialogStubs(),
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => null },
    "@tauri-apps/api/event": { listen: async () => () => {} },
    "@/lib/control": {
      control: {
        copyPrivateInvitation: async () => {
          throw new Error("Could not copy to the system clipboard. Save a private invitation file instead.");
        },
        clearPrivateInvitation: async () => "idle",
        privateInvitationStatus: async () => ({ active: false, remainingMs: 0, ttlMs: 90_000, clearError: null }),
        savePrivateFile: async () => false,
      },
    },
  })("@/features/network/invitations");

  await act(async () => root.render(createElement(Invitations, { status: localStatus })));
  await clickButton("Add another computer");
  await clickButton("Copy private invitation");

  assert.equal(clipboardCalls(), 0);
  const alert = document.querySelector('[role="alert"]');
  assert.ok(alert);
  assert.match(alert.textContent, /Could not copy to the system clipboard/);
  const dialogText = document.querySelector('[data-dialog="open"]').textContent;
  assert.doesNotMatch(dialogText, /copied|Clear now/i);
});

test("join review for a fleet invitation covers cleared clipboard and deleted files", async (t) => {
  const { root } = setupDom(t);
  const { Setup } = loader({
    "@tanstack/react-router": { useNavigate: () => () => {} },
    "@tauri-apps/api/window": {
      getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }),
    },
    "@/features/network/contribution": { ContributionReview: () => null },
    "@/features/network/invitations": { InviteSomeone: () => null, Invitations: () => null },
    "@/features/network/queries": { useChangeConnection: () => ({ isPending: false, reset() {}, mutate() {} }) },
    "@/lib/control": {
      control: {
        chooseSetupFile: async () => "/tmp/private.invitation",
        reviewSetup: async () => ({
          action: "fleet",
          name: "Nordic news",
          fingerprint: "abc",
          recommended: { cpu_millicores: 500, memory_bytes: 1024, disk_bytes: 1024 },
          replaces: null,
        }),
      },
    },
  })("@/features/network/setup");

  await act(async () =>
    root.render(
      createElement(Setup, {
        generation: 1,
        connect: () => {},
        saved: 0,
        remote: () => {},
        finish: () => {},
      }),
    ),
  );
  await clickButton("Join a network");
  await clickButton("Open invitation…");

  const text = document.querySelector("main").textContent;
  assert.match(text, /join the sender’s fleet/i);
  assert.match(text, /clipboard/i);
  assert.match(text, /delete/i);
  assert.doesNotMatch(text, /Delete both copies of the private invitation/);
});

test("failed auto-clear reports error, does not claim Clipboard cleared, and keeps Clear now for retry", async (t) => {
  const { root } = setupDom(t);
  let active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
  let clearCalls = 0;
  let onClipboardEvent = () => {};

  const { Invitations } = loader({
    "@/components/ui/dialog": dialogStubs(),
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => null },
    "@tauri-apps/api/event": {
      listen: async (_name, handler) => {
        onClipboardEvent = (payload) => handler({ payload });
        return () => {};
      },
    },
    "@/lib/control": {
      control: {
        copyPrivateInvitation: async () => {
          active = { active: true, remainingMs: 90_000, ttlMs: 90_000, clearError: null };
          return active;
        },
        clearPrivateInvitation: async () => {
          clearCalls += 1;
          active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
          return "cleared";
        },
        privateInvitationStatus: async () => active,
        savePrivateFile: async () => false,
      },
    },
  })("@/features/network/invitations");

  await act(async () => root.render(createElement(Invitations, { status: localStatus })));
  await clickButton("Add another computer");
  await clickButton("Copy private invitation");

  const clearError = "Could not clear the system clipboard. Clear it manually.";
  active = { active: true, remainingMs: 0, ttlMs: 90_000, clearError };
  await act(async () => {
    onClipboardEvent(active);
  });

  const dialog = document.querySelector('[data-dialog="open"]');
  assert.doesNotMatch(dialog.textContent, /Clipboard cleared\./);
  assert.doesNotMatch(dialog.textContent, /Fleet invitation copied\./);
  const alert = dialog.querySelector('[role="alert"]');
  assert.ok(alert);
  assert.match(alert.textContent, /Could not clear the system clipboard/);
  assert.match(dialog.textContent, /Clear now/);

  await clickButton("Close dialog");
  await clickButton("Add another computer");
  const reopened = document.querySelector('[data-dialog="open"]');
  assert.ok(reopened.querySelector('[role="alert"]'));
  assert.match(reopened.textContent, /Clear now/);

  await clickButton("Clear now");
  assert.equal(clearCalls, 1);
  assert.doesNotMatch(document.querySelector('[data-dialog="open"]').textContent, /Clear now/);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /Clipboard cleared\./);
});

test("failed Clear now during countdown shows alert immediately and after reopening", async (t) => {
  const { root } = setupDom(t);
  let active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
  let shouldFail = true;
  let onClipboardEvent = () => {};

  const { Invitations } = loader({
    "@/components/ui/dialog": dialogStubs(),
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => null },
    "@tauri-apps/api/event": {
      listen: async (_name, handler) => {
        onClipboardEvent = (payload) => handler({ payload });
        return () => {};
      },
    },
    "@/lib/control": {
      control: {
        copyPrivateInvitation: async () => {
          active = { active: true, remainingMs: 90_000, ttlMs: 90_000, clearError: null };
          return active;
        },
        clearPrivateInvitation: async () => {
          if (shouldFail) {
            const clearError = "Could not clear the system clipboard. Clear it manually.";
            active = { active: true, remainingMs: 85_000, ttlMs: 90_000, clearError };
            onClipboardEvent(active);
            throw clearError;
          }
          active = { active: false, remainingMs: 0, ttlMs: 90_000, clearError: null };
          onClipboardEvent(active);
          return "cleared";
        },
        privateInvitationStatus: async () => active,
        savePrivateFile: async () => false,
      },
    },
  })("@/features/network/invitations");

  await act(async () => root.render(createElement(Invitations, { status: localStatus })));
  await clickButton("Add another computer");
  await clickButton("Copy private invitation");

  await clickButton("Clear now");
  const dialog = document.querySelector('[data-dialog="open"]');
  const alert = dialog.querySelector('[role="alert"]');
  assert.ok(alert);
  assert.match(alert.textContent, /Could not clear the system clipboard/);
  assert.match(dialog.textContent, /Clear now/);

  await clickButton("Close dialog");
  await clickButton("Add another computer");
  const reopened = document.querySelector('[data-dialog="open"]');
  assert.ok(reopened.querySelector('[role="alert"]'));
  assert.match(reopened.querySelector('[role="alert"]').textContent, /Could not clear the system clipboard/);
  assert.match(reopened.textContent, /Clear now/);

  shouldFail = false;
  await clickButton("Clear now");
  assert.ok(document.querySelector('[data-dialog="open"]').querySelector('[role="alert"]') === null);
  assert.match(document.querySelector('[data-dialog="open"]').textContent, /Clipboard cleared\./);
});

test("updating and deleting this computer’s peer each need their own confirmation", async (t) => {
  const { root } = setupDom(t);
  const calls = [];
  const local = { ssh: null, data: null };
  const peer = { networkId: "ef".repeat(32), name: "Nordic news", peerId: "previous-id", state: "incompatible" };
  const review = {
    kind: "peer", network: "Nordic news", peerId: "previous-id", olderFolder: null,
    archiveFiles: 2, archiveBytes: 512, archiveFolder: "/private/archive", fingerprint: "reviewed",
  };
  let finishUpdate;
  const control = {
    peerAction: (...args) => {
      calls.push(["peerAction", ...args]);
      return new Promise((resolve) => (finishUpdate = resolve));
    },
    deletePeer: (...args) => calls.push(["deletePeer", ...args]),
    selectConnection: () => {},
  };
  const { StartPage } = loader({
    "@tanstack/react-query": {
      useQuery: ({ queryKey }) => ({ data: queryKey[0] === "discover" ? peer : review, isFetching: false }),
    },
    "@/features/network/remote-update": { RemoteUpdate: () => null },
    "@/features/network/first-remote-peer": { FirstRemotePeer: () => null },
    "@/features/network/contribution": { ContributionReview: () => null },
    "@/features/network/invitations": { InviteSomeone: () => null, Invitations: () => null },
    "@/features/update/update-pill": { UpdatePill: () => null },
    "@tanstack/react-router": { useNavigate: () => () => {} },
    "@/features/network/queries": {
      useChangeConnection: () => ({
        isPending: false,
        reset() {},
        mutate: (change, options) => void Promise.resolve(change()).then(() => {
          options?.onSuccess?.();
          options?.onSettled?.();
        }),
      }),
    },
    "@/lib/control": { control },
  })("@/features/network/start-page");
  const saved = [{ target: local, peerId: "previous-id" }];
  const show = (selected, state) =>
    act(async () =>
      root.render(
        createElement(StartPage, {
          choices: { data: { selected, saved, generation: 7 } },
          status: {},
          state,
          finish: () => {},
        }),
      ),
    );
  const text = () => document.querySelector("main").textContent;
  const clickExactly = (label) =>
    act(async () => [...document.querySelectorAll("button")].find((b) => b.textContent === label).click());

  await show(local, "update-peer");
  await clickButton("Update peer");
  assert.deepEqual(calls.splice(0), [["peerAction", "update", 7]]);
  await show(local, "local-stopped");
  assert.match(text(), /Updating the peer…/);
  assert.doesNotMatch(text(), /Start peer/);
  await act(async () => finishUpdate());

  await clickButton("Disconnect");
  await show(null, "choose");
  await clickExactly("This computer");
  assert.match(text(), /Different version/);
  await clickButton("Delete peer…");
  assert.match(text(), /Delete this peer\?.*Nordic news.*previous-id.*save its fleet secret.*2 standard WARC files.*\/private\/archive/);
  await clickButton("Cancel");
  assert.deepEqual(calls, []);
  await clickButton("Delete peer…");
  await clickExactly("Delete peer");
  assert.deepEqual(calls, [["deletePeer", "reviewed", 7]]);
  assert.match(text(), /Welcome to Open Web Corpus/);
});
