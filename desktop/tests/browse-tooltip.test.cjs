const assert = require("node:assert/strict");
const { test } = require("node:test");
const loader = require("./loader.cjs");

const { placePanel } = loader({})("@/features/browse/panel");

test("the tooltip sits below the highlight, above it when there is no room, and always inside the window", () => {
  const panel = { width: 300, height: 200 };
  const window = { width: 1000, height: 700 };
  assert.deepEqual(placePanel({ top: 100, bottom: 120, left: 400 }, panel, window), { top: 128, left: 400 });
  assert.deepEqual(placePanel({ top: 600, bottom: 620, left: 900 }, panel, window), { top: 392, left: 692 });
  assert.deepEqual(placePanel({ top: 50, bottom: 680, left: -20 }, panel, window), { top: 468, left: 8 });
});
