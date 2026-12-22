const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createElement } = require("react");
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

test("UpdatePillView displays version, peer mismatch, one-click update, fleet restart prompt and errors", () => {
  const load = loader({
    "@/lib/control": { control: {} },
    "@tauri-apps/api/event": { listen: async () => () => {} },
  });
  const { UpdatePillView } = load("@/features/update/update-pill");

  const base = {
    currentVersion: "0.1.20",
    latestVersion: "0.2.0",
    releaseUrl: "https://github.com/ekkuleivonen/open-web-corpus/releases/tag/v0.2.0",
    state: "available",
    canSelfUpdate: true,
    blockReason: null,
    error: null,
    triggeredByFleet: false,
  };

  const available = renderToStaticMarkup(
    createElement(UpdatePillView, {
      update: base,
      peerVersion: "0.1.19",
      onCheck: () => {},
      onApply: () => {},
    }),
  );
  assert.match(available, /v0\.1\.20/);
  assert.match(available, /peer v0\.1\.19/);
  assert.match(available, /Update to 0\.2\.0/);

  const ready = renderToStaticMarkup(
    createElement(UpdatePillView, {
      update: { ...base, state: "readyToRestart", triggeredByFleet: true },
      onCheck: () => {},
      onApply: () => {},
    }),
  );
  assert.match(ready, /Restart to update to 0\.2\.0/);

  const blocked = renderToStaticMarkup(
    createElement(UpdatePillView, {
      update: { ...base, canSelfUpdate: false, blockReason: "development build" },
      onCheck: () => {},
      onApply: () => {},
    }),
  );
  assert.match(blocked, /v0\.2\.0 available/);
  assert.doesNotMatch(blocked, /Update to 0\.2\.0/);

  const failed = renderToStaticMarkup(
    createElement(UpdatePillView, {
      update: { ...base, state: "error", error: "offline" },
      onCheck: () => {},
      onApply: () => {},
    }),
  );
  assert.match(failed, /Update check failed/);
  assert.doesNotMatch(failed, /up to date/);
});
