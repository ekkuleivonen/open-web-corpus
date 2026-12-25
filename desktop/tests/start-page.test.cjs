const assert = require("node:assert/strict");
const { test } = require("node:test");
const React = require("react");
const { renderToStaticMarkup } = require("react-dom/server");

const loader = require("./loader.cjs");

function screen(target, data, error, saved = []) {
  const modules = {
    "@tanstack/react-query": { useIsMutating: () => 0, useQuery: () => ({}) },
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
      }),
    },
    "./research-header": { ResearchHeader: () => null },
    "./research-sidebar": { ResearchSidebar: () => null },
    "./menu-bar": { MenuBar: () => null },
    "./menu-commands": { MenuCommands: () => "workspace-shortcuts" },
    "./network-scope": { NetworkScope: () => null },
    "./status-bar": { StatusBar: () => null },
    "@/lib/control": { control: { reviewDelete: async () => null } },
  };
  const load = loader(modules);
  const html = renderToStaticMarkup(React.createElement(load("@/app/shell").Shell));
  return html.replace(/<[^>]*>/g, " ");
}

const here = { ssh: null, data: null };
const verified = { peer: { peerId: "abc", activeCrawls: 0 }, generation: 1, network: "lab", ssh: null };

function blocked(text) {
  assert.doesNotMatch(text, /workspace-screen|workspace-shortcuts/);
}

test("only a verified running peer opens the workspace and shortcuts", () => {
  blocked(screen(null, verified));
  blocked(screen(here));
  blocked(screen(here, { confirm: { target: here, peerId: "different-peer" } }));
  assert.match(screen(here, verified), /workspace-screen.*workspace-shortcuts/);
});

test("a stopped, failing or outdated peer closes the workspace and says what to do", () => {
  const seen = [
    screen(here, { peer: null }),
    screen(here, verified, "It broke"),
    screen(here, null, "control protocol mismatch: update owc"),
    screen(here, null, "control protocol mismatch: update this client"),
  ];
  for (const page of seen) blocked(page);
  assert.equal(new Set(seen).size, seen.length);
  assert.match(seen[0], /OWC is stopped.*Start it/);
  assert.match(seen[1], /It broke/);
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

test("the status bar shows pages on the move and views that were skipped", () => {
  const statusBarMod = loader({
    "@tanstack/react-router": { Link: ({ children }) => React.createElement("a", null, children) },
    "@/app/research": { useOptionalResearch: () => null },
    "@/features/network/invitations": { InviteDialog: () => null, InviteSomeone: () => null },
    "@/features/computers/menu": { ComputersMenu: () => null },
    "@/features/network/queries": {
      useChoices: () => ({ data: { selected: here, saved: [{ target: here }], generation: 1 } }),
    },
    "@/features/peer/queries": {
      useStatus: () => ({
        data: {
          network: null,
          peer: {
            peerId: "me",
            networkId: "abc123456789",
            activeCrawls: 0,
            neighbours: {},
            boardPeers: 1,
            solo: true,
            moving: {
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
  assert.match(html, /2 of 5.*shared_view/);
});

test("the tiles behind the logo keep moving and are never all dark or all lit", () => {
  const { light, columns, rows } = loader({})("@/components/start-page-mark");
  const at = (seconds) => Array.from({ length: columns * rows }, (_, i) => light(i % columns, Math.floor(i / columns), seconds));
  const average = (values) => values.reduce((sum, value) => sum + value, 0) / values.length;
  for (let seconds = 0; seconds < 600; seconds++) {
    const now = at(seconds);
    assert.ok(now.every((value) => value >= 0 && value <= 1));
    const lit = average(now);
    assert.ok(lit > 0.1 && lit < 0.9, `${lit} at ${seconds} s`);
    const moved = average(at(seconds + 1).map((value, i) => Math.abs(value - now[i])));
    assert.ok(moved > 0.1, `${moved} at ${seconds} s`);
  }
});
