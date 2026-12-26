const assert = require("node:assert/strict");
const { test } = require("node:test");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

test("newerFleetVersion only follows active peers in the same fleet with a strictly newer version", () => {
  const load = loader({});
  const { newerFleetVersion } = load("@/features/update/fleet-version");

  const peer = { peerId: "self", fleetId: "fleet-a", removed: ["removed-mate"] };
  const report = (peer_id, fleet_id, software_version) => ({
    peer_id,
    fleet_id,
    published: 100,
    software_version,
    contribution: {},
    usage: { cpu: null, memory: null, stored_bytes: 0 },
  });

  assert.equal(newerFleetVersion("0.1.20", peer, [report("other", "fleet-b", "9.9.9")]), null);
  assert.equal(newerFleetVersion("0.1.20", peer, [report("removed-mate", "fleet-a", "9.9.9")]), null);
  assert.equal(newerFleetVersion("0.1.20", peer, [report("self", "fleet-a", "9.9.9")]), null);
  assert.equal(newerFleetVersion("0.1.20", peer, [report("mate-1", "fleet-a", "0.1.20")]), null);
  assert.equal(newerFleetVersion("0.1.20", peer, [report("mate-1", "fleet-a", "0.1.19")]), null);
  assert.equal(newerFleetVersion("0.1.20", peer, [report("mate-1", "fleet-a", "not-semver")]), null);

  assert.equal(
    newerFleetVersion("0.1.20", peer, [
      report("mate-1", "fleet-a", "0.2.0"),
      report("mate-2", "fleet-a", "0.3.0"),
      report("outsider", "fleet-b", "9.9.9"),
    ]),
    "0.3.0",
  );
});

test("the update slot shows one thing at a time and acts on what it shows", () => {
  const load = loader({
    "@/lib/control": { control: {} },
    "@tauri-apps/api/event": { listen: async () => () => {} },
  });
  const { UpdatePillView } = load("@/features/update/update-pill");
  const show = (update, props) => {
    const calls = [];
    const shown = UpdatePillView({
      update: {
        currentVersion: "0.1.20",
        latestVersion: "0.2.0",
        releaseUrl: null,
        state: "available",
        canSelfUpdate: true,
        blockReason: null,
        error: null,
        triggeredByFleet: false,
        ...update,
      },
      onCheck: () => calls.push("check"),
      onApply: () => calls.push("apply"),
      ...props,
    });
    if (shown.type === "button" && !shown.props.disabled) shown.props.onClick();
    const html = renderToStaticMarkup(shown);
    return {
      calls,
      title: shown.props.title,
      text: html.replace(/<[^>]*>/g, ""),
      loadingTiles: html.match(/data-loading-tiles/g)?.length ?? 0,
    };
  };

  for (const state of ["idle", "upToDate"]) {
    const current = show({ state }, { peerVersion: "0.1.19" });
    assert.deepEqual(current.calls, ["check"]);
    assert.match(current.text, /0\.1\.20.*0\.1\.19/);
  }
  const checking = show({ state: "checking" });
  assert.deepEqual(checking.calls, []);
  assert.equal(checking.text, show({ state: "idle" }).text);

  for (const state of ["available", "readyToRestart"]) {
    const offered = show({ state });
    assert.deepEqual(offered.calls, ["apply"]);
    assert.doesNotMatch(offered.text, /0\.1\.20/);
    assert.match(offered.title, /0\.1\.20.*0\.2\.0/);
  }

  const updating = ["available", "staging", "applying", "readyToRestart"].map((state) =>
    show({ state }, { isApplying: true }),
  );
  for (const update of updating) {
    assert.deepEqual(update.calls, []);
    assert.equal(update.loadingTiles, 1);
    assert.equal(update.text, updating[0].text);
  }
  assert.equal(show({ state: "staging" }).loadingTiles, 1);

  const blocked = show({ canSelfUpdate: false, blockReason: "development build" });
  assert.deepEqual(blocked.calls, []);
  assert.match(blocked.title, /development build/);

  const failed = show({ state: "updateFailed", error: "disk full" });
  assert.deepEqual(failed.calls, ["apply"]);
  assert.equal(failed.title, "disk full");
  assert.deepEqual(show({}, { applyError: "disk full" }).calls, ["apply"]);
  assert.deepEqual(show({ state: "checkFailed", error: "offline" }).calls, ["check"]);
  assert.deepEqual(show({ state: "reopenNeeded" }, { applyError: "closed" }).calls, []);
});
