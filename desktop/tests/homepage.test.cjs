const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { destinations } = require("./loader.cjs")({})("@/app/navigation");

function homepage(t) {
  const read = (file) => readFileSync(path.join(__dirname, "../../site/public", file), "utf8");
  const { window } = new JSDOM(read("index.html"), { runScripts: "outside-only", pretendToBeVisual: true });
  t.after(() => window.close());
  const motion = new window.EventTarget();
  motion.matches = false;
  window.matchMedia = () => motion;
  window.ResizeObserver = window.IntersectionObserver = class { observe() {} disconnect() {} };
  const one = (selector) => window.document.querySelector(selector);
  const all = (selector) => Array.from(window.document.querySelectorAll(selector));
  const click = (action) => one(`[data-action="${action}"]`).click();
  for (const script of all("script[src]")) window.eval(read(script.getAttribute("src")));
  return { window, motion, one, all, click };
}

test("the homepage follows the desktop order, opens a linked site and waits for Run", (t) => {
  const { one, all, click, window } = homepage(t);
  const previewLabels = destinations
    .filter((item) => item.command !== "go-agent" && item.command !== "go-views")
    .map((item) => item.label);
  for (const selector of ["#switch button", "#title option"]) {
    assert.deepEqual(all(selector).map((item) => item.textContent), previewLabels);
  }
  assert.equal(one("#switch [aria-current]").textContent, "Browse");
  one(".sites input").value = "missing.test";
  one(".sites form").requestSubmit();
  assert.match(one(".hint").textContent, /No matching/);
  one(".suggestions button").click();
  one(".linked").click();
  click("city:0");
  click("capture:3");
  assert.match(one(".plane").textContent, /503.*No document was saved/s);
  assert.ok(one(".tree") === null);
  one("#workspace").dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  click("capture:0");
  click("match");
  assert.match(one(".sql").textContent, /c.site = 'openmaps.test'.*e.name = 'h1'/s);
  assert.ok(one(".table-wrap") === null);
  click("run");
  assert.match(one(".table-wrap").textContent, /Helsinki on the map/);
  click("return");
  assert.match(one(".tree").textContent, /Helsinki on the map/);
  click("go:crawls");
  assert.match(one(".list").textContent, /Still collecting.*Limit reached.*Finished/s);
  click("crawl:1");
  assert.match(one(".aside").textContent, /openmaps.test/);
  one(".chart").dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  assert.deepEqual(all(".chart").map((chart) => chart.getAttribute("aria-valuenow")), ["26", "26"]);
});

test("the homepage only tilts on mouse movement, and settles on exit or reduced motion", (t) => {
  const { window, motion, one } = homepage(t);
  const root = one("#try-owc");
  root.getBoundingClientRect = () => ({ left: 10, top: 20, width: 400, height: 300 });
  const move = (pointerType, clientX, buttons = 0) => {
    root.dispatchEvent(new window.PointerEvent("pointermove", { pointerType, clientX, clientY: 320, buttons }));
    return one(".mini").style.transform;
  };
  assert.equal(move("touch", 10), "");
  const tilt = move("mouse", 410);
  assert.equal(tilt, "rotateX(2deg) rotateY(-2.8deg)");
  assert.equal(move("mouse", 10, 1), tilt);
  root.dispatchEvent(new window.PointerEvent("pointerleave"));
  assert.equal(one(".mini").style.transform, "");
  assert.notEqual(move("mouse", 10), tilt);
  motion.matches = true;
  motion.dispatchEvent(new window.Event("change"));
  assert.equal(one(".mini").style.transform, "");
  assert.equal(move("mouse", 410), "");
});

test("the homepage shows SQL the desktop peer can run", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const { one, all, click } = homepage(t);
  const owc = require("./peer.cjs")(t);
  const check = () => owc("sql", require("./peer.cjs").empty(one(".sql").textContent));
  one(".centre").click();
  click("city:0");
  click("capture:0");
  click("match");
  check();
  click("return");
  click("tree:1");
  click("match");
  check();
  const actions = all(".qside button").map((button) => button.dataset.action);
  assert.equal(actions.length, 8);
  for (const action of actions) {
    click(action);
    check();
  }
});
