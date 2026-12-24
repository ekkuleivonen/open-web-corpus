const assert = require("node:assert/strict");
const { test } = require("node:test");

const { litTiles, tileAmount } = require("./loader.cjs")({})("@/lib/tiles");

test("a small amount lights one tile, zero lights none and no amount overflows its slots", () => {
  assert.deepEqual([0, 0.0001, 0.05, 0.35, 1].map((share) => litTiles(share, 0.05, 20)), [0, 1, 1, 7, 20]);
  for (const highest of [1, 8, 9, 158, 12_345]) {
    const amount = tileAmount(highest, 8);
    assert.ok(amount * 8 >= highest);
    assert.ok(litTiles(highest, amount, 8) >= Math.min(highest, 5));
  }
  assert.equal(tileAmount(8, 8), 1);
  assert.equal(tileAmount(9, 8), 2);
});
