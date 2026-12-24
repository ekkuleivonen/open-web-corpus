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
  window.setTimeout = (...args) => setTimeout(...args);
  window.clearTimeout = (timer) => clearTimeout(timer);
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
  const finish = () => {
    for (let now = 0; frames.length; now += 500) {
      const due = frames;
      frames = [];
      for (const frame of due) frame(now);
    }
  };
  const choose = (index) => {
    one(".plot input").value = index;
    one(".plot input").dispatchEvent(new window.Event("input"));
  };
  return { one, all, enter: () => enter(), finish, choose };
}

test("the homepage agent answers by itself, and Approve only starts the crawl sooner", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  for (const approve of [false, true]) {
    const { one, all, enter, finish } = homepage(t, false);
    assert.equal(all("rect.lit").length, 0);
    enter();
    t.mock.timers.tick(700);
    assert.match(one(".step.running b").textContent, /SQL/);
    t.mock.timers.tick(1100);
    assert.equal(one(".approve").hidden, false);
    if (approve) {
      one(".approve").click();
      one(".approve").click();
    } else {
      t.mock.timers.tick(2400);
    }
    assert.equal(one(".approve").hidden, true);
    assert.ok(one(".reply").classList.contains("waiting"));
    assert.equal(all("rect.lit").length, 0);
    t.mock.timers.tick(1000);
    finish();
    assert.equal(all(".waiting, .working, .running").length, 0);
    assert.equal(one(".amount").textContent, "$19.99");
  }
});

test("every step of the homepage chart follows the last and shows a page with its price", (t) => {
  const { one, all, choose } = homepage(t, true);
  const steps = Number(one(".plot input").max) + 1;
  const pages = new Set();
  let previous = "$7.99";
  for (let step = 0; step < steps; step++) {
    choose(step);
    const [, from, to] = one(".plot input").getAttribute("aria-valuetext").match(/(\$[\d.]+) to (\$[\d.]+)$/);
    assert.equal(from, previous);
    assert.equal(one(".amount").textContent, to);
    assert.equal(all("rect.chosen").length, litTiles(Number(to.slice(1)), 1, 20));
    const said = one(".article mark").textContent;
    const rounded = `$${Math.round(Number(to.slice(1)))} `;
    assert.ok(said.includes(to) || said.includes(rounded), `${said} does not give ${to}`);
    pages.add(one(".where a").href);
    previous = to;
  }
  assert.equal(pages.size, steps);
});

test("the homepage shows SQL the desktop peer can run", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const { one } = homepage(t, true);
  const peer = require("./peer.cjs");
  peer(t)("sql", peer.empty(one(".step code").textContent));
});
