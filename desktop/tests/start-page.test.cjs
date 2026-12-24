const assert = require("node:assert/strict");
const { test } = require("node:test");
const React = require("react");
const { renderToStaticMarkup } = require("react-dom/server");

const loader = require("./loader.cjs");

function screen(target, data, error, saved = []) {
  const modules = {
    "@/features/network/queries": {
      useChoices: () => ({ data: { selected: target, saved, generation: 1 } }),
      useChangeConnection: () => ({}),
    },
    "@/features/peer/queries": { useStatus: () => ({ data, error }) },
    "@/features/agent/agent-screen": { AgentScreen: () => null },
    "@/features/browse/browse-screen": { BrowseScreen: () => "workspace-screen" },
    "@/features/crawls/crawls-screen": { CrawlView: React.Fragment, CrawlsScreen: () => null },
    "@/features/crawls/new-crawl-dialog": { NewCrawlDialog: () => null },
    "@/features/logs/logs-screen": { LogsScreen: () => null },
    "@/features/network/network-screen": { NetworkScreen: () => null },
    "@/features/peer/peer-screen": { PeerScreen: () => null },
    "@/features/query/query-screen": { QueryScreen: () => null },
    "@/features/views/views-screen": { ViewsScreen: () => null },
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
    "./research": {
      ResearchProvider: ({ children }) => children,
      useResearch: () => ({
        researches: [{ id: "research-1", view: "browse", browse: { view: { kind: "landing" } }, sql: {}, agent: {} }],
        activeResearchId: "research-1",
        operationalView: null,
        openOperational: () => {},
        setResearchView: () => {},
        setSqlText: () => {},
        restoreSqlHistory: () => {},
        runSql: () => {},
        cancelSql: () => {},
        clearSql: () => {},
        toggleSqlInspector: () => {},
      }),
    },
    "./research-header": { ResearchHeader: () => null },
    "./research-sidebar": { ResearchSidebar: () => null },
    "./menu-bar": { MenuBar: () => null },
    "./menu-commands": { MenuCommands: () => "workspace-shortcuts" },
    "./network-scope": { NetworkScope: () => null },
    "./status-bar": { StatusBar: () => null },
    "@/lib/control": {},
  };
  const load = loader(modules);
  const html = renderToStaticMarkup(React.createElement(load("@/app/shell").Shell));
  return html.replace(/<[^>]*>/g, " ");
}

const remote = { ssh: "vps", data: null };
const verified = { peer: { peerId: "abc", activeCrawls: 0 }, generation: 1, network: "lab", ssh: "vps" };

function blocked(text) {
  assert.doesNotMatch(text, /workspace-screen|workspace-shortcuts/);
  assert.match(text, /New connection/);
}

test("only a verified running peer opens the workspace and shortcuts", () => {
  const welcome = screen(null, verified);
  assert.doesNotMatch(welcome, /workspace-screen|workspace-shortcuts|Start peer/);
  assert.match(welcome, /Welcome.*Network.*Finish.*Welcome to Open Web Corpus.*Join a network.*Start a new network.*Connect to an existing peer/);
  assert.match(screen(null, null, null, [{ target: remote }]), /Saved connections/);
  blocked(screen(remote));
  const changed = screen(remote, { confirm: { target: remote, peerId: "different-peer" } });
  blocked(changed);
  assert.match(changed, /different-peer.*Save and connect/);
  assert.match(screen(remote, verified), /workspace-screen.*workspace-shortcuts/);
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

test("protocol mismatch directs the user to update only the older side", () => {
  const olderPeer = screen(remote, verified, "control protocol mismatch: update owc");
  const olderApp = screen(remote, verified, "control protocol mismatch: update this client");
  blocked(olderPeer);
  blocked(olderApp);
  assert.match(olderPeer, /Update the peer.*Update remote owc/);
  assert.match(olderApp, /Update the desktop app/);
  assert.doesNotMatch(olderApp, /install.sh|Update remote owc/);
  const local = screen({ ssh: null, data: null }, null, "control protocol mismatch: update owc");
  blocked(local);
  assert.match(local, /Update the peer\s+Update peer\s+Disconnect/);
  assert.doesNotMatch(local, /Retry|Update remote owc/);
  assert.doesNotMatch(olderPeer, /Update peer/);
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

test("restoring the measured contribution clears CPU and memory limits while keeping storage persisted", () => {
  const { ContributionReview, editedLimits } = loader({})("@/features/network/contribution");
  const MiB = 2 ** 20;
  const GiB = 2 ** 30;
  const recommended = { cpu_millicores: 375, memory_bytes: 750 * MiB + 600, disk_bytes: 40 * GiB };
  const draft = new FormData();
  draft.set("cpu_millicores", "25");
  draft.set("memory_bytes", "512");
  draft.set("disk_bytes", "40");
  const limits = editedLimits(draft, recommended);
  assert.deepEqual(limits, { cpu_millicores: 25, memory_bytes: 512 * MiB, disk_bytes: 40 * GiB });
  const render = (limits) => renderToStaticMarkup(React.createElement(ContributionReview, { name: "Nordic news", recommended, limits }));
  assert.match(render(limits), /Your contribution to Nordic news.*25 millicores.*512 MiB/);
  draft.set("cpu_millicores", "375");
  draft.set("memory_bytes", "750");
  const restored = editedLimits(draft, recommended);
  assert.deepEqual(restored, { disk_bytes: 40 * GiB });
  assert.match(render(restored), /Your recommended contribution to Nordic news.*375 millicores.*750 MiB/);
  assert.deepEqual(limits, { cpu_millicores: 25, memory_bytes: 512 * MiB, disk_bytes: 40 * GiB });
});

test("confirming setup carries the reviewed storage recommendation even without editing", () => {
  const { confirmedLimits } = loader({})("@/features/network/contribution");
  const GiB = 2 ** 30;
  const recommended = { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 69 * GiB };
  assert.deepEqual(confirmedLimits({}, recommended), { disk_bytes: 69 * GiB });
  assert.deepEqual(confirmedLimits({ cpu_millicores: 500 }, recommended), {
    cpu_millicores: 500,
    disk_bytes: 69 * GiB,
  });
  assert.deepEqual(confirmedLimits({ disk_bytes: 40 * GiB }, recommended), { disk_bytes: 40 * GiB });
  assert.deepEqual(confirmedLimits({}, { ...recommended, disk_bytes: null }), {});
});

test("finish distinguishes a new fleet from a private invitation and connectivity from setup", () => {
  const { Finish } = loader({ "@/lib/control": {}, "@tanstack/react-router": { useNavigate: () => () => {} } })("@/features/network/setup");
  function finish(action, neighbours) {
    const status = { ...verified, ssh: null, peer: { ...verified.peer, neighbours } };
    return renderToStaticMarkup(React.createElement(Finish, { action, status })).replace(/<[^>]*>/g, " ");
  }
  const waiting = finish("network", {});
  assert.match(waiting, /Looking for other peers.*don’t need to join again.*Invite someone.*cannot recover.*Save fleet secret.*Add another computer.*Open Network/);
  assert.doesNotMatch(waiting, /Connected to other peers/);
  const added = finish("fleet", { laptop: null });
  assert.match(added, /Connected to other peers/);
  assert.doesNotMatch(added, /cannot recover|Looking for other peers/);
  const promoted = finish("promote", {});
  assert.match(promoted, /Network created.*Invite someone.*Save fleet secret/);
});

test("solo onboarding shows start-or-join choices while keeping workspace mounted", () => {
  const { Setup } = loader({
    "@/features/network/queries": { useChangeConnection: () => ({ reset() {}, isPending: false }) },
    "@/lib/control": {},
    "@tanstack/react-router": { useNavigate: () => () => {} },
  })("@/features/network/setup");
  const html = renderToStaticMarkup(
    React.createElement(Setup, {
      solo: true,
      saved: 1,
      generation: 1,
      cancel: () => {},
      connect: () => {},
      remote: () => {},
      finish: () => {},
    }),
  ).replace(/<[^>]*>/g, " ");
  assert.match(html, /Back to workspace.*Start or join a network.*Start your own network.*Join a network/);
});

test("SSH solo peer does not offer local onboarding and status bar shows skipped solo views", () => {
  const statusBarMod = loader({
    "@tanstack/react-router": { Link: ({ children }) => React.createElement("a", null, children) },
    "@/app/research": { useOptionalResearch: () => null },
    "@/features/network/network-switcher": { NetworkSwitcher: () => null },
    "@/features/network/queries": {
      useChoices: () => ({ data: { selected: remote, saved: [{ target: remote }], generation: 1 } }),
    },
    "@/features/peer/queries": {
      useStatus: () => ({
        data: {
          network: null,
          peer: {
            peerId: "remote-solo",
            networkId: "abc123456789",
            activeCrawls: 0,
            neighbours: {},
            boardPeers: 1,
            solo: true,
            soloImport: {
              imported: 2,
              total: 5,
              bytesRemaining: 1024,
              skippedViews: ["shared_view"],
              error: null,
            },
          },
        },
        isError: false,
        isPending: false,
      }),
    },
    "@/features/update/update-pill": { UpdatePill: () => null },
  })("@/app/status-bar");
  const html = renderToStaticMarkup(React.createElement(statusBarMod.StatusBar)).replace(/<[^>]*>/g, " ");
  assert.match(html, /Not in a network/);
  assert.doesNotMatch(html, /Start or join a network|Solo mode/);
  assert.match(html, /Moving your captures \(2\/5\).*Skipped views: shared_view/);
});
