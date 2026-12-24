const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createElement, createContext } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryObserver } = require("@tanstack/react-query");
const loader = require("./loader.cjs");

const laptop = { generation: 1, networkId: "nordic", fleetId: "mine", peerId: "laptop" };
const helsinki = { ...laptop, peerId: "helsinki" };
const load = (fleetPeer) => loader({ "@/lib/control": { control: { fleetPeer } } })("@/features/peer/fleet");

function show(client, status, fleet, queries, result) {
  const { PeerScreen } = loader({
    "@tanstack/react-query": {
      useQueryClient: () => client,
      useQuery: (options) => {
        if (options.queryKey[0] === "this-computer") return { data: { peerId: "computer-7" } };
        queries.push(options.queryKey);
        return result;
      },
      useMutation: () => ({}),
      useIsMutating: () => 0,
    },
    "./queries": { useStatus: () => ({ data: status, isSuccess: true, dataUpdatedAt: 61000 }) },
    "./fleet": fleet,
    "./details": { PeerLabel: ({ id, local }) => (local ? "This computer" : id), Details: () => null, Rename: () => null },
    "./peer-action": { RunPeerAction: createContext(null) },
    "./remote": { RemoteControls: ({ mode }) => mode },
    "@/lib/control": { control: {} },
    "@/lib/native": {},
    "@/features/network/invitations": { Invitations: () => null },
    "@/components/layout/screen": {
      Screen: ({ children }) => children,
      InspectorSection: ({ children }) => children,
      PropertyList: () => null,
    },
  })("@/features/peer/peer-screen");
  return renderToStaticMarkup(createElement(PeerScreen));
}

test("opening My fleet with 100 more peers inspects just the connected peer, not Alice or removed IDs", () => {
  const client = new QueryClient();
  const fleetIds = Object.fromEntries(Array.from({ length: 100 }, (_, n) => [`computer-${n}`, "mine"]));
  const peer = {
    ...laptop,
    fleetIds: { ...fleetIds, alice: "other", gone: "mine", laptop: "mine" },
    removed: ["gone"],
  };
  const status = { peer, network: "Nordic news", generation: 1, ssh: "cloud" };
  const queries = [];
  const fleet = load(() => assert.fail("unexpected private request"));
  const html = show(client, status, fleet, queries, { isPending: true });
  assert.deepEqual(queries, [fleet.fleetKey(laptop)]);
  assert.equal(html.match(/aria-current=/g).length, 101);
  assert.match(html, /laptop.*Connected peer.*computer-6<.*This computer<span[^>]+>No recent details.*computer-8</);
  assert.doesNotMatch(html, /alice|gone/);
  assert.deepEqual(fleet.members({ ...peer, removed: ["laptop"] }), []);
  client.clear();
});

test("cached details after rejection or exhausted retries are never labelled live", async () => {
  const client = new QueryClient();
  const status = { peer: { ...laptop, fleetIds: { laptop: "mine" }, removed: [] }, ssh: "remote" };
  const recent = { data: { profile: { name: "Laptop" } }, dataUpdatedAt: 1000 };
  for (const [reply, label] of [["Rejected", "Unverified"], ["Unreachable", "Unreachable"]]) {
    const fleet = load(() => reply);
    const error = await fleet.request(laptop, "Inspect").catch((e) => e);
    const failed = show(client, status, fleet, [], { ...recent, error, isError: true });
    assert.match(failed, new RegExp(`${label}.*last known details.*Last seen.*1 min`));
    assert.doesNotMatch(failed, /Live reply/);
    assert.equal(failed.includes("recovery"), reply === "Unreachable");
    const live = show(client, status, fleet, [], { ...recent, isSuccess: true });
    assert.match(live, /Live reply.*Updated/);
    assert.doesNotMatch(live, /last known/);
  }
  client.clear();
});

test("a late Helsinki reply never becomes the selection, another fleet, network or session", async () => {
  const pending = Promise.withResolvers();
  const queried = [];
  const fleet = load(({ peerId }) => {
    queried.push(peerId);
    return peerId === "helsinki" ? pending.promise : { Details: { peerId } };
  });
  const client = new QueryClient();
  const observer = new QueryObserver(client, fleet.inspection(helsinki));
  const stop = observer.subscribe(() => {});
  try {
    const first = observer.refetch();
    observer.setOptions(fleet.inspection(laptop));
    await observer.refetch();
    pending.resolve({ Details: { peerId: "helsinki", profile: { name: "Helsinki" } } });
    await first;
    assert.deepEqual(queried, ["helsinki", "laptop"]);
    assert.equal(observer.getCurrentResult().data.peerId, "laptop");
    for (const scope of [{ networkId: "other" }, { fleetId: "alice" }, { generation: 2 }]) {
      assert.equal(fleet.known(client, { ...helsinki, ...scope }), undefined);
    }
  } finally {
    stop();
    client.clear();
  }
});

test("only a reachability failure retries, preserving the original last seen time until a fresh answer", async () => {
  const client = new QueryClient();
  let replies = [];
  const fleet = load((_, operation) => {
    assert.equal(operation, "Inspect");
    return replies.shift();
  });
  const inspect = () => client.fetchQuery({ ...fleet.inspection(helsinki), retryDelay: 0 });
  const reply = { Details: { peerId: "helsinki" } };
  try {
    replies = ["Unreachable", reply];
    await inspect();
    const seen = fleet.known(client, helsinki).dataUpdatedAt;
    replies = ["Unreachable", "Unreachable", "Unreachable", reply];
    await assert.rejects(inspect, fleet.Unreachable);
    assert.equal(replies.length, 1);
    const stale = fleet.known(client, helsinki);
    assert.equal(stale.dataUpdatedAt, seen);
    assert.deepEqual(stale.data, reply.Details);
    await inspect();
    assert.equal(fleet.known(client, helsinki).error, null);
    for (const refused of ["Rejected", { Details: { peerId: "alice" } }, { Failed: "busy" }]) {
      replies = [refused, reply];
      await assert.rejects(inspect, (e) => !(e instanceof fleet.Unreachable));
      assert.equal(replies.length, 1);
    }
  } finally {
    client.clear();
  }
});

test("editing memory leaves a rounded storage limit and an unchanged CPU cap alone", () => {
  const { editedLimits, changes } = loader({})("@/features/network/contribution");
  const MiB = 2 ** 20;
  const recommended = { cpu_millicores: 375, memory_bytes: 750 * MiB + 600, disk_bytes: 40 * 2 ** 30 + 33 };
  const saved = { cpu_millicores: 500, memory_bytes: null, disk_bytes: 40 * 2 ** 30 + 7 };
  const draft = new FormData();
  draft.set("cpu_millicores", "500");
  draft.set("memory_bytes", "256");
  draft.set("disk_bytes", "40");
  assert.deepEqual(changes(saved, editedLimits(draft, recommended, saved)), {
    cpu_millicores: "Keep",
    memory_bytes: { At: 256 * MiB },
    disk_bytes: "Keep",
  });
  assert.deepEqual(changes(saved, {}), {
    cpu_millicores: "Recommended",
    memory_bytes: "Keep",
    disk_bytes: "Recommended",
  });
});

test("a recovery action needs exhausted retries and a fresh failure after SSH, never a rejected identity", () => {
  const { inspectionState, Unreachable } = load(() => assert.fail());
  const seen = { isSuccess: true, dataUpdatedAt: 10, errorUpdatedAt: 0 };
  assert.equal(inspectionState({ ...seen, failureCount: 1 }), "checking");
  assert.equal(inspectionState({ ...seen, isFetching: true, isFetchedAfterMount: false }), "checking");
  const failed = { ...seen, isError: true, isSuccess: false, error: new Unreachable(), errorUpdatedAt: 20 };
  assert.equal(inspectionState(failed), "recovery");
  const restart = { at: 30, stopped: false };
  assert.equal(inspectionState(failed, restart), "reconnecting");
  assert.equal(inspectionState({ ...failed, errorUpdatedAt: 40 }, restart), "recovery");
  assert.equal(inspectionState({ ...seen, dataUpdatedAt: 41 }, restart), "running");
  const stop = { at: 30, stopped: true };
  assert.equal(inspectionState(failed, stop), "stopped");
  assert.equal(inspectionState({ ...failed, error: Error("busy") }, stop), "failed");
});

test("only a missing fleet protocol offers an update without a successful inspection", async () => {
  const { RemoteControls } = loader({
    "@tanstack/react-query": { useMutation: () => ({}) },
    "@/features/network/queries": { useChoices: () => ({}) },
    "@/lib/control": {},
    "./fleet": load(() => assert.fail()),
  })("@/features/peer/remote");
  for (const [reply, expected] of [
    ["UnsupportedProtocol", "unsupported"],
    ["Rejected", "rejected"],
    [{ Details: { peerId: "alice" } }, "rejected"],
    [{ Failed: "The peer is busy." }, "failed"],
  ]) {
    const fleet = load(() => reply);
    const error = await fleet.request(helsinki, "Inspect").catch((e) => e);
    assert.equal(fleet.inspection(helsinki).retry(0, error), false);
    const mode = fleet.inspectionState({ isError: true, error });
    assert.equal(mode, expected);
    const html = renderToStaticMarkup(createElement(RemoteControls, {
      member: helsinki, name: "Helsinki", mode: mode === "failed" ? null : mode,
    }));
    assert.equal(html.includes("Update OWC"), expected === "unsupported");
    assert.doesNotMatch(html, /Restart|Start peer|Stop peer/);
  }
});

test("the editor can reduce a saved cap above the recommendation and keeps storage persisted", () => {
  const { Editor, editedLimits, changes } = loader({
    "@/components/ui/dialog": Object.fromEntries(
      ["Content", "Description", "Footer", "Header", "Title"].map((k) => ["Dialog" + k, "div"]),
    ),
  })("@/features/network/contribution");
  const GiB = 2 ** 30;
  const recommended = { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 45 * GiB };
  const limits = { memory_bytes: 3 * GiB, disk_bytes: 17 };
  const html = renderToStaticMarkup(createElement(Editor, {
    name: "Nordic news", recommended, storedBytes: 50 * GiB, limits, save() {}, cancel() {},
  }));
  for (const [name, min, max] of [
    ["cpu_millicores", "0.25", 2],
    ["memory_bytes", "0.5", 3],
    ["disk_bytes", "1", 45 * GiB],
  ]) {
    const field = html.match(new RegExp(`<input[^>]*id="${name}"[^>]*>`))[0];
    assert.match(field, new RegExp(`min="${min}"`));
    assert.match(field, new RegExp(`max="${max}"`));
  }
  const draft = new FormData();
  draft.set("memory_bytes", "2");
  draft.set("disk_bytes", "17");
  assert.deepEqual(editedLimits(draft, recommended, limits), { memory_bytes: 2 * GiB, disk_bytes: 17 });
  const restored = new FormData();
  restored.set("cpu_millicores", "2");
  restored.set("memory_bytes", "2");
  restored.set("disk_bytes", "45");
  assert.deepEqual(editedLimits(restored, recommended, {}), { disk_bytes: 45 * GiB });
  assert.deepEqual(changes(limits, editedLimits(restored, recommended, {})), {
    cpu_millicores: "Keep",
    memory_bytes: "Recommended",
    disk_bytes: { At: 45 * GiB },
  });
});

test("peer details describe contribution without claiming storage is additional space", () => {
  const { Details } = loader({
    "@/components/layout/screen": { InspectorSection: ({ children }) => children },
    "@/components/timestamp": { Timestamp: () => null },
    "@/components/ui/button": { Button: "button" },
    "@/components/ui/dialog": Object.fromEntries(
      ["", "Content", "Description", "Footer", "Header", "Title"].map((k) => ["Dialog" + k, "div"]),
    ),
    "@/components/ui/input": { Input: "input" },
    "@/features/network/contribution": { Editor: () => null, changes: () => ({}) },
  })("@/features/peer/details");
  const GiB = 2 ** 30;
  const html = renderToStaticMarkup(createElement(Details, {
    network: "Nordic news",
    info: {
      capacity: { cpu_millicores: 4000, memory_bytes: 8 * GiB, disk_bytes: 460 * GiB },
      available: { cpu_millicores: 2000, memory_bytes: 4 * GiB, disk_bytes: 138 * GiB },
      contribution: { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 69 * GiB },
      recommended: { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 69 * GiB },
      limits: { cpu_millicores: null, memory_bytes: null, disk_bytes: 69 * GiB },
      storedBytes: 10 * GiB,
      activeCrawls: 0,
      patterns: [],
      logs: [],
    },
  }));
  assert.match(html, /Contribution is an estimate, not usage or a reservation\./);
  assert.doesNotMatch(html, /additional space/);
});
