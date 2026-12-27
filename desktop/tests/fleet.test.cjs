const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const { QueryClient, QueryObserver } = require("@tanstack/react-query");
const loader = require("./loader.cjs");

const laptop = { generation: 1, networkId: "nordic", fleetId: "mine", peerId: "laptop" };
const helsinki = { ...laptop, peerId: "helsinki" };
const load = (fleetPeer) => loader({ "@/lib/control": { control: { fleetPeer } } })("@/features/peer/fleet");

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
  const maximum = { cpu_millicores: 1000, memory_bytes: 2000 * MiB, disk_bytes: 80 * 2 ** 30 };
  assert.deepEqual(changes(saved, editedLimits(draft, recommended, maximum, saved)), {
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

test("the editor goes from the recommendation up to the whole computer and keeps storage persisted", () => {
  const { Editor, editedLimits, changes } = loader({
    "@/components/ui/dialog": Object.fromEntries(
      ["", "Content", "Description", "Footer", "Header", "Title"].map((k) => ["Dialog" + k, "div"]),
    ),
  })("@/features/network/contribution");
  const GiB = 2 ** 30;
  const recommended = { cpu_millicores: 2000, memory_bytes: 2 * GiB, disk_bytes: 45 * GiB };
  const maximum = { cpu_millicores: 4000, memory_bytes: 8 * GiB - 5, disk_bytes: 90 * GiB };
  const limits = { memory_bytes: 3 * GiB, disk_bytes: 100 * GiB };
  const html = renderToStaticMarkup(createElement(Editor, {
    name: "Nordic news", recommended, maximum, storedBytes: 50 * GiB, limits, save() {}, cancel() {},
  }));
  for (const [name, min, max] of [
    ["cpu_millicores", "0.25", 4],
    ["memory_bytes", "0.5", 7.5],
    ["disk_bytes", "1", 100],
  ]) {
    const field = html.match(new RegExp(`<input[^>]*id="${name}"[^>]*>`))[0];
    assert.match(field, new RegExp(`min="${min}"`));
    assert.match(field, new RegExp(`max="${max}"`));
  }
  assert.match(html, /Recommended 2 · Up to 4 cores/);
  assert.match(html, /It isn’t a cap/);
  const draft = new FormData();
  draft.set("cpu_millicores", "4");
  draft.set("memory_bytes", "7.5");
  draft.set("disk_bytes", "90");
  assert.deepEqual(editedLimits(draft, recommended, maximum, limits), {
    cpu_millicores: 4000,
    memory_bytes: 8 * GiB - 5,
    disk_bytes: 90 * GiB,
  });
  const restored = new FormData();
  restored.set("cpu_millicores", "2");
  restored.set("memory_bytes", "2");
  restored.set("disk_bytes", "45");
  assert.deepEqual(editedLimits(restored, recommended, maximum, {}), { disk_bytes: 45 * GiB });
  assert.deepEqual(changes(limits, editedLimits(restored, recommended, maximum, {})), {
    cpu_millicores: "Keep",
    memory_bytes: "Recommended",
    disk_bytes: { At: 45 * GiB },
  });
});

