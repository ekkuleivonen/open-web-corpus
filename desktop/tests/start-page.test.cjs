const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const ts = require("typescript");
const React = require("react");
const { renderToStaticMarkup } = require("react-dom/server");

function loader(modules) {
  function load(id) {
    if (modules[id]) return modules[id];
    if (!id.startsWith("@/")) return require(id);
    const base = path.join(__dirname, "../src", id.slice(2));
    const fileName = fs.existsSync(`${base}.tsx`) ? `${base}.tsx` : `${base}.ts`;
    const { outputText } = ts.transpileModule(fs.readFileSync(fileName, "utf8"), {
      fileName,
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    });
    const exports = {};
    new Function("exports", "require", outputText)(exports, load);
    return exports;
  }
  return load;
}

function screen(target, data, error) {
  const modules = {
    "@/features/network/queries": {
      useChoices: () => ({ data: { selected: target, saved: [], generation: 1 } }),
      useChangeConnection: () => ({}),
    },
    "@/features/peers/queries": { useStatus: () => ({ data, error }) },
    "@/features/crawls/new-crawl-dialog": { NewCrawlDialog: () => "crawl-dialog" },
    "@tanstack/react-router": { Outlet: () => "workspace-screen" },
    "./menu-bar": { MenuBar: () => null },
    "./menu-commands": { MenuCommands: () => "workspace-shortcuts" },
    "./network-scope": { NetworkScope: () => null },
    "./sidebar": { Sidebar: () => null },
    "./status-bar": { StatusBar: () => null },
    "@/lib/control": {},
  };
  const load = loader(modules);
  const html = renderToStaticMarkup(React.createElement(load("@/app/shell").Shell));
  return html.replace(/<[^>]*>/g, " ");
}

const remote = { ssh: "vps", network: "lab", data: null };
const verified = { peer: { connectedPeers: 0, pendingApproval: false }, generation: 1, network: "lab", ssh: "vps" };

function blocked(text) {
  assert.doesNotMatch(text, /workspace-screen|workspace-shortcuts|crawl-dialog/);
  assert.match(text, /New connection/);
}

test("only verified and approved peers mount the workspace and shortcuts, even with no neighbours", () => {
  blocked(screen(null, verified));
  assert.match(screen(null), /No connections saved yet.*Connect to a peer/);
  blocked(screen(remote));
  const approval = screen(remote, { ...verified, peer: { pendingApproval: true, connectedPeers: 0 } });
  blocked(approval);
  assert.match(approval, /Waiting for approval/);
  const changed = screen(remote, { confirm: { target: remote, peerId: "different-peer", networkId: "network-id" } });
  blocked(changed);
  assert.match(changed, /network-id.*different-peer.*Save and connect/);
  assert.match(screen(remote, verified), /workspace-screen.*workspace-shortcuts.*crawl-dialog/);
});

test("a failed poll closes the workspace and never offers a local start for SSH", () => {
  const failed = screen(remote, verified, "SSH failed");
  blocked(failed);
  assert.match(failed, /Peer state unknown.*Retry/);
  assert.doesNotMatch(failed, /Peer stopped|Start peer/);
  const stopped = screen(remote, { peer: null });
  blocked(stopped);
  assert.match(stopped, /Peer stopped.*Start peer/);
  assert.match(screen({ ...remote, ssh: null }, { peer: null }), /Start peer/);
});

test("protocol mismatch directs the member to update only the older side", () => {
  const olderPeer = screen(remote, verified, "control protocol mismatch: update owc");
  const olderApp = screen(remote, verified, "control protocol mismatch: update this client");
  blocked(olderPeer);
  blocked(olderApp);
  assert.match(olderPeer, /Update the peer.*Update remote owc/);
  assert.match(olderApp, /Update the desktop app/);
  assert.doesNotMatch(olderApp, /install.sh|Update remote owc/);
});

test("a lost update reply waits for fresh inspection without replaying the change", async () => {
  const { QueryClient, MutationObserver } = require("@tanstack/react-query");
  const client = new QueryClient({ defaultOptions: { mutations: { retry: 1, retryDelay: 0 } } });
  const events = [];
  const inspection = Promise.withResolvers();
  const started = Promise.withResolvers();
  let observer;
  const load = loader({
    "@/features/network/queries": { useChoices: () => ({ data: { saved: [] } }) },
    "@/lib/control": { control: { updateRemote: async () => { events.push("apply"); throw Error("SSH lost"); } } },
    "@tanstack/react-query": {
      useQuery: () => ({ refetch: () => { events.push("inspect"); started.resolve(); return inspection.promise; } }),
      useMutation: (options) => {
        observer = new MutationObserver(client, options);
        return observer.getCurrentResult();
      },
    },
  });
  const { RemoteUpdate } = load("@/features/network/remote-update");
  renderToStaticMarkup(React.createElement(RemoteUpdate, { ssh: "vps", setPreparing: (busy) => events.push(busy) }));
  const result = assert.rejects(observer.mutate({ ssh: "vps" }), /SSH lost/);
  await started.promise;
  assert.equal(observer.getCurrentResult().isPending, true);
  assert.deepEqual(events, [true, "apply", "inspect"]);
  inspection.resolve();
  await result;
  assert.deepEqual(events, [true, "apply", "inspect", false]);
});

test("menu switches use the shared selection, reject old menu events and disconnect without fallback", () => {
  let handle;
  let menu;
  let generation = 8;
  const selections = [];
  const load = loader({
    react: { useEffect: (effect) => effect() },
    "@tauri-apps/api/core": { invoke: async (_, args) => { menu = args; } },
    "@tanstack/react-query": { useIsMutating: () => 0 },
    "@/features/network/queries": { useChangeConnection: () => ({ mutate: (change) => change() }) },
    "@/lib/native": { isMac: true, useMenuEvents: (listener) => { handle = listener; } },
    "@/lib/control": {
      connectionGeneration: () => generation,
      control: { selectConnection: (target) => selections.push(target) },
    },
  });
  const { MenuBar } = load("@/app/menu-bar");
  const { connectionState } = load("@/features/network/connection-state");
  const local = { ...remote, ssh: null };
  const choices = { generation, selected: local, saved: [{ target: local }, { target: remote }] };
  function render(error) {
    const state = connectionState(choices.selected, verified, error);
    renderToStaticMarkup(React.createElement(MenuBar, { choices, state, blocked: false }));
  }
  render();
  assert.equal(menu.status, "Connected");
  handle("tray:8:1");
  choices.selected = remote;
  choices.generation = ++generation;
  render("SSH failed");
  assert.equal(menu.status, "Disconnected");
  handle("tray:8:0");
  handle("tray:9:disconnect");
  assert.deepEqual(selections, [remote, null]);
});
