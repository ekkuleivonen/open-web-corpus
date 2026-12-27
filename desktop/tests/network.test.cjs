const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

const world = require("../src/features/network/world.json");
const results = loader({ "./world.json": world })("@/features/network/reports");
const GiB = 2 ** 30;

function report(id, fleet, country, cores, cpuUsed, connection = null) {
  return {
    peer_id: id, fleet_id: fleet, published: 100_000, connection,
    contribution: { ip_country: country, cpu_millicores: cores * 1000, memory_bytes: 2 * GiB, disk_bytes: null },
    usage: {
      cpu: { elapsed_ms: 60_000, cpu_ms: 60_000 * cpuUsed, contributed_millicore_ms: 60_000 * cores * 1000 },
      memory: null, stored_bytes: GiB,
    },
  };
}

const reports = [
  report("a", "one", "FI", 1, 1, "direct"),
  report("b", "one", "FI", 3, 1, "relayed"),
  report("c", "two", "DE", 12, 2),
  report("d", "three", null, 0, 0),
];

test("usage is matched by elapsed core-time, including explicit zeroes but not missing measurements", () => {
  const data = structuredClone(reports);
  data[0].usage.cpu = { elapsed_ms: 120_000, cpu_ms: 120_000, contributed_millicore_ms: 120_000_000 };
  data[0].usage.memory = { elapsed_ms: 30_000, resident_bytes: 1024, contributed_bytes: 0 };
  data[1].usage.cpu = null;
  data[2].contribution.memory_bytes = null;
  data[3].contribution.memory_bytes = 0;
  const { cpu, memory, stored } = results.usage(data);
  assert.equal(cpu.fraction, 4 / 14);
  assert.equal(cpu.contributed, 13000);
  assert.equal(cpu.used, 3000);
  assert.deepEqual(cpu.durations, [120_000, 60_000, 60_000]);
  assert.deepEqual(memory, { durations: [30_000], used: 1024, contributed: 0 });
  assert.equal(stored, 4 * GiB);
  assert.equal(results.usage([data[3]]).cpu.fraction, null);
  assert.equal(results.readings(data, "disk_bytes").total, null);
  const { values } = results.readings(data, "memory_bytes");
  assert.deepEqual(values, [2 * GiB, 2 * GiB, 0]);
  assert.equal(results.median(values), 2 * GiB);
  assert.equal(results.median([]), null);
  assert.equal(results.distribution(data, "memory_bytes", "c").rows.some((r) => r.connected), false);
});

test("Network opens and refreshes locally; native keyboard choices filter one network without any peer or SQL lookups", async (t) => {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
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
  let removed = [];
  let scope = { generation: 1, networkId: "first" };
  let waiting = null;
  let answer = { connected_peer: "a", reports, neighbours: true, catching_up: true };
  const control = { reports: async (input) => { calls.push(input); return answer; } };
  const { NetworkScreen } = loader({
    "./reports": results,
    "@/lib/control": { control },
    "@/features/computers/list": { useComputers: () => ({ computers: [] }) },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: { ...scope, network: scope.networkId, peer: { ...scope, removed, waiting } } }) },
    "@/components/layout/screen": { Screen: ({ actions, children }) => createElement("section", {}, actions, children), EmptyState: ({ children }) => children },
  })("@/features/network/network-screen");
  const render = () => act(async () => root.render(createElement(QueryClientProvider, { client }, createElement(NetworkScreen))));
  const text = () => document.body.textContent;
  const details = () => document.querySelector("section[aria-live]").textContent;
  const click = (label) => act(async () => [...document.querySelectorAll("button")].find((b) => b.textContent === label).click());
  const select = async (index, value) => act(async () => {
    const box = document.querySelectorAll("select")[index];
    box.focus();
    assert.ok(document.activeElement === box);
    box.value = value;
    assert.equal(box.value, value);
    box.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  await render();
  assert.equal([...document.querySelectorAll("button")].filter((b) => b.textContent === "Invite someone").length, 1);
  assert.match(text(), /4 peers from 3 people.*Catching up.*Known IP countries2.*3 of 4 peers reported an IP country/);
  const connections = [...document.querySelectorAll("tr")].map((row) => row.children[4]?.textContent);
  assert.deepEqual(connections.slice(-5), ["Connection", "direct", "relayed", "Not known yet", "Not known yet"]);
  assert.match(details(), /CPU16 cores2 cores4 of 4/);
  assert.match(details(), /4 cores used on average · 16 cores contributed · 25%/);
  assert.match(details(), /It takes 1 peer.*75%/);
  assert.match(details(), /1 to <2Connected peer/);
  assert.equal(document.querySelectorAll("svg[role=img] path").length > 200, true);
  assert.equal(document.querySelectorAll("img, iframe, [href^='http']").length, 0);
  await select(1, "FI");
  assert.match(details(), /Finland.*2 peers from 1 person.*CPU4 cores2 cores/);
  await select(2, "disk_bytes");
  assert.match(details(), /No share to compare: no readings.*0 of 2 peers reported/);
  await select(0, "continent");
  await select(1, "Europe");
  assert.match(details(), /Europe.*3 peers from 2 people/);
  await select(1, "Unknown");
  assert.match(details(), /Unknown.*1 peer from 1 person.*CPU0 cores0 cores/);
  assert.doesNotMatch(details(), /Connected peer/);
  await click("Whole network");
  assert.match(details(), /4 peers from 3 people.*CPU16 cores2 cores/);
  removed = ["c"];
  await render();
  assert.match(details(), /3 peers from 2 people.*CPU4 cores/);
  assert.deepEqual(calls, [scope]);
  answer = { connected_peer: "p0", neighbours: true, reports: Array.from({ length: 101 }, (_, i) =>
    report(`p${i}`, `f${i % 29}`, i < 80 ? "FI" : null, 1, 0)) };
  await click("Refresh");
  assert.match(text(), /101 peers from 29 people.*80 of 101 peers reported an IP country/);
  await select(1, "Europe");
  assert.match(details(), /80 peers from 29 people/);
  assert.deepEqual(calls, [scope, scope]);
  let release;
  answer = new Promise((resolve) => { release = resolve; });
  await click("Refresh");
  scope = { generation: 2, networkId: "other" };
  answer = { connected_peer: "d", neighbours: false, reports: [{ ...reports[3], usage: { cpu: null, memory: null, stored_bytes: 0 } }] };
  await render();
  await act(async () => release({ connected_peer: "a", reports }));
  assert.match(text(), /1 peer from 1 person.*Looking for other peers.*No known IP countries.*Utilisation unknown.*Not measured yet/);
  assert.doesNotMatch(text(), /Finland · 1|16 cores|4 peers from 3 people/);
  assert.deepEqual(calls.at(-1), scope);
  assert.equal(calls.length, 4);
  assert.match(text(), /Running on this computer only/);
  waiting = "Nobody has answered.";
  await render();
  assert.match(text(), /Nobody has answered\./);
  assert.doesNotMatch(text(), /Running on this computer only|Looking for other peers/);
  await click("Paste an invitation");
  assert.match(text(), /A newer invitation to other only adds contacts/);
});

test("Network board shows wrong clock and no internet without mislabelling them as cannot render pages", async (t) => {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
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

  const peerReport = (id, renders_pages, lock_reason) => ({
    ...report(id, "fleet-1", "FI", 2, 0, "direct"),
    renders_pages,
    lock_reason,
  });

  assert.equal(results.unavailableReason(peerReport("p1", true, null)), null);
  assert.equal(results.unavailableReason(peerReport("p2", false, "wrongClock")), "Wrong clock");
  assert.equal(results.unavailableReason(peerReport("p3", false, "noInternet")), "No internet");
  assert.equal(results.unavailableReason(peerReport("p4", false, "browserBroken")), "Cannot render pages");
  assert.equal(results.unavailableReason(peerReport("p5", false, "sandboxBlocked")), "Cannot render pages");
  assert.equal(results.unavailableReason(peerReport("p6", false, null)), "Reason unknown");

  let answer = {
    connected_peer: "p1",
    neighbours: true,
    catching_up: false,
    reports: [
      peerReport("p1", true, null),
      peerReport("p2", false, "wrongClock"),
    ],
  };
  const control = { reports: async () => answer };
  const { NetworkScreen } = loader({
    "./reports": results,
    "@/lib/control": { control },
    "@/features/computers/list": { useComputers: () => ({ computers: [] }) },
    "@tauri-apps/api/window": { getCurrentWindow: () => ({ onDragDropEvent: async () => () => {} }) },
    "@/features/peer/queries": {
      useStatus: () => ({
        isSuccess: true,
        data: {
          generation: 1,
          network: "atlas",
          peer: { generation: 1, networkId: "atlas", fleetId: "fleet-1", removed: [], waiting: null },
        },
      }),
    },
    "@/components/layout/screen": {
      Screen: ({ actions, children }) => createElement("section", {}, actions, children),
      EmptyState: ({ children }) => children,
    },
  })("@/features/network/network-screen");

  const render = () =>
    act(async () => root.render(createElement(QueryClientProvider, { client }, createElement(NetworkScreen))));
  const click = (label) =>
    act(async () => [...document.querySelectorAll("button")].find((b) => b.textContent === label).click());

  await render();
  const wrongClockBoard = document.body.textContent;
  assert.match(wrongClockBoard, /p2.*Wrong clock/);
  assert.doesNotMatch(wrongClockBoard, /Cannot render pages/);

  answer = {
    connected_peer: "p1",
    neighbours: true,
    catching_up: false,
    reports: [
      peerReport("p1", true, null),
      peerReport("p2", false, "wrongClock"),
      peerReport("p3", false, "noInternet"),
      peerReport("p4", false, "browserBroken"),
      peerReport("p5", false, "sandboxBlocked"),
      peerReport("p6", false, null),
    ],
  };
  await click("Refresh");
  const allRows = [...document.querySelectorAll("details tbody tr")].map((row) => row.children[0].textContent);
  assert.equal(allRows.length, 6);
  assert.doesNotMatch(allRows[0], /Wrong clock|Cannot render pages|No internet/);
  assert.match(allRows[1], /Wrong clock/);
  assert.doesNotMatch(allRows[1], /Cannot render pages/);
  assert.match(allRows[2], /No internet/);
  assert.doesNotMatch(allRows[2], /Cannot render pages/);
  assert.match(allRows[3], /Cannot render pages/);
  assert.match(allRows[4], /Cannot render pages/);
  assert.match(allRows[5], /Reason unknown/);
  assert.doesNotMatch(allRows[5], /Cannot render pages/);

  const filterInput = document.querySelector("input[type='search']");
  await act(async () => {
    const set = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
    set.call(filterInput, "wrong clock");
    filterInput.dispatchEvent(new window.Event("input", { bubbles: true }));
    filterInput.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  const filteredRows = [...document.querySelectorAll("details tbody tr")].map((row) => row.children[0].textContent);
  assert.equal(filteredRows.length, 1);
  assert.match(filteredRows[0], /p2.*Wrong clock/);
});

test("only the default route redirects to Browse; explicit destinations keep their shortcuts", () => {
  const routes = loader({
    "@tanstack/react-router": {
      createRootRoute: () => ({ addChildren: (routes) => routes }), createRoute: (route) => route,
      createRouter: ({ routeTree }) => routeTree, createHashHistory: () => null, redirect: ({ to }) => new Error(to),
    },
    "@/features/network/network-screen": {}, "@/features/crawls/crawls-screen": {}, "@/features/logs/logs-screen": {},
    "@/features/query/query-screen": {}, "@/features/views/views-screen": {}, "./shell": {},
  })("@/app/router").router;
  assert.throws(routes.find((r) => r.path === "/").beforeLoad, /\/browse/);
  const { destinationFor, destinations } = loader({})("@/app/navigation");
  assert.deepEqual(destinations.map((item) => item.label), ["Browse", "SQL", "Agent", "Crawls", "Logs", "Network", "Views"]);
  for (const [key, name] of Object.entries({
    1: "browse", 2: "sql", 3: "agent", 4: "crawls", 6: "logs", 7: "network", 8: "views",
  })) {
    const destination = destinationFor(`go-${name}`);
    assert.equal(destination.key, key);
    const route = routes.find((r) => r.path === destination.to);
    assert.equal(route.path, `/${name}`);
    assert.equal(route.beforeLoad, undefined);
  }
});
