const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { litTiles } = require("./loader.cjs")({})("@/lib/tiles");

function homepage(t, reducedMotion) {
  const read = (file) => readFileSync(path.join(__dirname, "../../site/public", file), "utf8");
  const { window } = new JSDOM(read("index.html"), { runScripts: "outside-only" });
  t.after(() => window.close());
  let enter = () => {};
  let frames = [];
  window.requestAnimationFrame = (frame) => frames.push(frame);
  window.matchMedia = () => ({ matches: reducedMotion });
  window.IntersectionObserver = class {
    constructor(callback) {
      enter = () => callback([{ isIntersecting: true }], this);
    }
    observe() {}
    disconnect() {}
  };
  const one = (selector) => window.document.querySelector(selector);
  const all = (selector) => Array.from(window.document.querySelectorAll(selector));
  for (const script of all("script[src]")) window.eval(read(script.getAttribute("src")));
  const play = () => {
    for (let now = 0; frames.length; now += 100) {
      const due = frames;
      frames = [];
      for (const frame of due) frame(now);
    }
  };
  const cells = (row) => Array.from(row.cells, (cell) => cell.textContent);
  return { one, all, enter: () => enter(), play, cells };
}

test("the homepage query runs by itself and ends with every row and step shown", (t) => {
  const { one, all, enter, play } = homepage(t, false);
  assert.equal(all("rect.lit").length, 0);
  assert.equal(all(".rows tbody .waiting").length, all(".rows tbody tr").length);
  all(".rows button")[0].focus();
  assert.equal(all(".rows .selected").length, 0);
  enter();
  play();
  assert.equal(all(".waiting, .working, .running").length, 0);
  assert.equal(one(".amount").textContent, "$19.99");
});

test("every homepage row matches its step in the chart and its saved article", (t) => {
  const { one, all, cells } = homepage(t, true);
  const rows = all(".rows tbody tr");
  assert.match(one(".status .done").textContent, new RegExp(`^${rows.length} rows`));
  for (const row of rows) {
    row.querySelector("button").focus();
    const [published, price, url] = cells(row);
    assert.deepEqual(all(".rows .selected").map(cells), [[published, price, url]]);
    assert.equal(one(".when").textContent, published);
    assert.equal(one(".amount").textContent, `$${price}`);
    assert.equal(one(".where a").href, url);
    assert.ok(one(".article mark").textContent.includes(`$${price}`));
    assert.equal(all("rect.chosen").length, litTiles(Number(price), 1, 20));
  }
});

test("the homepage query returns the rows shown from the passages shown", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const { one, all, cells } = homepage(t, true);
  const quote = (value) => `'${value.replaceAll("'", "''")}'`;
  const rows = all(".rows tbody tr");
  const passages = rows.map((row) => {
    row.querySelector("button").focus();
    return one(".article p").textContent;
  });
  const values = (make) => rows.map((row, index) => `(${index}, ${make(cells(row), index)})`).join(", ");
  const query = `WITH captures(capture_id, url) AS (VALUES ${values(([, , url]) => quote(url))}),
    dom(capture_id, name, text) AS (VALUES ${values((_, index) => `'p', ${quote(passages[index])}`)}),
    json(capture_id, path, string_value) AS (VALUES ${values(([published]) => `'["datePublished"]', '${published}T12:00:00Z'`)})
    ${one(".query").textContent}`;
  const answer = JSON.parse(require("./peer.cjs")(t)("sql", "--format", "json", query));
  assert.deepEqual(
    answer.rows.map(({ published, price, url }) => [published, String(price), url]),
    rows.map(cells),
  );
});
