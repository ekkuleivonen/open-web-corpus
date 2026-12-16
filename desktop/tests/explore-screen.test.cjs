const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const loader = require("./loader.cjs");

async function explore(t, answers, prepare) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  prepare?.(window);
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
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
  const scope = { generation: 1, networkId: "retail" };
  const control = { sql: async (query) => {
    calls.push(query);
    if (!answers.has(query)) throw Error(`Unexpected SQL: ${query}`);
    const result = answers.get(query);
    if (result instanceof Error) throw result;
    return Array.isArray(result) ? { rows: result, coverage: "Indexed" } : result;
  } };
  let menu;
  let pathname = "/explore";
  const imports = {
    "@/lib/control": { control },
    "@/lib/native": { useMenuEvents: (listener) => { menu = listener; } },
    "@/components/layout/screen": { Screen: ({ children }) => children, PropertyList: () => null },
    "@tanstack/react-router": {
      useRouterState: ({ select }) => select({ location: { pathname } }),
      useNavigate: () => ({ to }) => render(to),
    },
    "./navigation": {},
  };
  const load = loader(imports);
  imports["./session"] = imports["@/app/session"] = load("@/app/session");
  for (const file of ["sql", "reads", "site-layout", "site-graph", "sites", "pages", "elements"]) imports[`./${file}`] = load(`@/features/explore/${file}`);
  const { ExploreScreen } = load("@/features/explore/explore-screen");
  const { MenuCommands } = load("@/app/menu-commands");
  function render(to) {
    pathname = to;
    root.render(createElement(QueryClientProvider, { client }, createElement(ExploreScreen, { scope }), createElement(MenuCommands)));
  }
  await act(async () => render("/explore"));
  const pane = () => document.querySelector("section:not([inert])");
  const button = (label) => {
    const match = [...pane().querySelectorAll("button")].find((b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label);
    assert.ok(match, `Missing ${label} in ${pane().textContent}`);
    return match;
  };
  const click = (label) => act(async () => button(label).click());
  const input = document.querySelector("input");
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, "www.north.test");
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await click("Search");
  return { calls, pane, button, click, scope, draft: imports["./session"].queryDraft,
    refresh: () => act(async () => menu("refresh")), back: () => act(async () => render("/explore")) };
}

const sql = loader({})("@/features/explore/sql");
const site = "citysound.test";
const url = `https://${site}/products/speaker`;
const lookup = (format) => new Map([
  [sql.siteSql("www.north.test"), [["north.test"]]],
  [sql.linkedSitesSql("north.test"), [[site, 2]]],
  [sql.hostsSql(site, 0), [[site]]],
  [sql.branchSql(site, site, "/", 0), [["products/", null]]],
  [sql.branchSql(site, site, "/products/", 0), [[null, url]]],
  [sql.historySql(site, url, 0), [["id", "2026-05-28T20:27:00Z", 200, "[]", null, `text/${format}`, format, "crawl", "peer", true]]],
  [sql.documentSql(site, "id"), [[null]]],
]);

async function openCapture(ui) {
  for (const label of [`Open pages on ${site}`, site, "products/", url]) await ui.click(label);
  await act(async () => ui.pane().querySelector("li button").click());
}

test("back from Query restores the price, scroll and linked site without refreshing hidden layers", async (t) => {
  const answers = lookup("html");
  answers.set(sql.nodesSql(site, "id", "dom", null, 0), [[0, "document", null, 5, null, null]]);
  answers.set(sql.nodesSql(site, "id", "json", null, 0), [[0, "object", "[]", "[]", 3, null]]);
  answers.set(sql.nodesSql(site, "id", "json", 0, 0), [[1, "number", '["price"]', "[]", 3, "129"]]);
  const ui = await explore(t, answers);
  await openCapture(ui);
  await ui.click("Embedded JSON");
  await ui.click("Children of $");
  const price = ui.button('"price": 129');
  ui.pane().scrollTop = 111;
  await act(async () => price.click());
  assert.equal(document.activeElement, ui.button("Find matching paths in SQL"));
  await ui.click("Find matching paths in SQL");
  assert.deepEqual(ui.draft.get(), { sql: sql.matchingSql(site, { path: '["price"]' }), from: "/explore", scope: ui.scope });
  assert.ok(ui.pane().closest("[hidden]"));
  await ui.refresh();
  await ui.back();
  assert.equal(document.activeElement, price);
  assert.equal(ui.pane().scrollTop, 111);
  assert.deepEqual(ui.calls, [...answers.keys()]);
  await act(async () => price.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  assert.equal(ui.pane().getAttribute("aria-label"), "Captures");
  await ui.refresh();
  assert.deepEqual(ui.calls.slice(answers.size), [sql.historySql(site, url, 0)]);
  await act(async () => document.querySelector('[aria-label^="Back to Pages"]').click());
  assert.equal(document.activeElement, ui.button(url));
  await act(async () => document.querySelector('[aria-label^="Back to Sites"]').click());
  assert.equal(document.activeElement, ui.button(`Open pages on ${site}`));
  assert.equal(ui.button("Open pages on north.test").getAttribute("aria-pressed"), "false");
});

test("moving through rows keeps the column window even when the next rows are shorter", async (t) => {
  const answers = lookup("csv");
  const rows = Array.from({ length: 51 }, (_, i) => [i, 13, `row ${i}`]);
  answers.set(sql.cellsSql(site, "id", 1, 0), rows);
  answers.set(sql.cellsSql(site, "id", 13, 0), rows);
  answers.set(sql.cellsSql(site, "id", 13, 50), [[50, 2, null]]);
  const ui = await explore(t, answers);
  await openCapture(ui);
  await ui.click("Next columns");
  await ui.click("row 0");
  await ui.click("Next");
  assert.equal(ui.calls.at(-1), sql.cellsSql(site, "id", 13, 50));
  assert.doesNotMatch(ui.pane().textContent, /Find matching/);
  assert.match(ui.pane().textContent, /shorter/);
  await ui.click("Previous");
  assert.equal(ui.button("row 0").getAttribute("aria-pressed"), "false");
});

test("only matching coverage is inherited; a partial branch and a failed child remain visible", async (t) => {
  const answers = lookup("html");
  answers.set(sql.branchSql(site, site, "/products/", 0), {
    rows: [[null, url], ["old/", null]], coverage: "97 of 100 archived captures", indexingUncertain: true,
  });
  answers.set(sql.branchSql(site, site, "/products/old/", 0), Error("Missing holder"));
  const ui = await explore(t, answers);
  assert.equal(ui.pane().textContent.match(/Indexed/g).length, 1);
  for (const name of [`Open pages on ${site}`, site, "products/", "old/"]) await ui.click(name);
  assert.equal(ui.pane().textContent.match(/Indexed/g).length, 1);
  assert.match(ui.pane().textContent, /97 of 100 archived captures.*Missing holder.*Try again/);
  assert.doesNotMatch(ui.pane().textContent, /No pages/);
});

test("dragging, focus, resizing and motion are local; only opening Pages reads again and stops the graph", async (t) => {
  let resize, frame;
  const motion = { matches: false, addEventListener(_, change) { this.change = change; }, removeEventListener() {} };
  const ui = await explore(t, lookup("html"), (window) => {
    Object.defineProperty(document, "hidden", { value: false });
    window.matchMedia = () => motion;
    window.requestAnimationFrame = (draw) => { frame = draw; return 1; };
    window.cancelAnimationFrame = () => { frame = null; };
    window.ResizeObserver = class {
      constructor(fn) { resize = fn; }
      observe() {}
      disconnect() {}
    };
    window.IntersectionObserver = class {
      constructor(fn) { this.show = fn; }
      observe(group) {
        Object.defineProperties(group, { clientWidth: { value: 886, writable: true }, clientHeight: { value: 500 } });
        this.show([{ isIntersecting: true }]);
      }
      disconnect() {}
    };
  });
  const node = ui.button(`Open pages on ${site}`);
  const initial = node.style.transform;
  frame(performance.now() + 100);
  assert.notEqual(node.style.transform, initial);
  await act(async () => node.focus());
  const held = node.style.transform;
  frame(performance.now() + 200);
  assert.equal(node.style.transform, held);
  assert.match(ui.pane().textContent, /Linked from 2 URLs/);
  const arrow = ui.pane().querySelector("line");
  const sources = arrow.parentElement.querySelector("text");
  assert.equal(arrow.getAttribute("marker-end"), "url(#active)");
  assert.equal(sources.textContent, "2");
  function position() {
    const [x, y, x1, y1, x2, y2] = [sources.getAttribute("x"), sources.getAttribute("y"),
      ...["x1", "y1", "x2", "y2"].map((attr) => arrow.getAttribute(attr))].map(Number);
    assert.ok((x - x1) * (x - x2) < 0);
    assert.ok(Math.abs((x - x1) * (y2 - y1) - (y - y1) * (x2 - x1)) < 0.001);
    return x;
  }
  const beforeResize = position();
  motion.matches = true;
  motion.change();
  assert.equal(frame, null);
  node.parentElement.clientWidth = 550;
  resize();
  assert.notEqual(node.style.transform, held);
  assert.notEqual(position(), beforeResize);
  node.setPointerCapture = () => {};
  const pointer = (type, x) => act(async () => node.dispatchEvent(new window.MouseEvent(type, { bubbles: true, clientX: x, detail: 1 })));
  await pointer("pointerdown", 100);
  const start = node.style.transform;
  const beforeDrag = position();
  await pointer("pointermove", 170);
  assert.notEqual(node.style.transform, start);
  assert.notEqual(position(), beforeDrag);
  await pointer("pointerup", 170);
  await pointer("click", 170);
  assert.deepEqual(ui.calls, [sql.siteSql("www.north.test"), sql.linkedSitesSql("north.test")]);
  motion.matches = false;
  motion.change();
  assert.ok(frame);
  await ui.click(`Open pages on ${site}`);
  assert.equal(frame, null);
  assert.equal(ui.calls.at(-1), sql.hostsSql(site, 0));
});

test("a missing holder for links does not prevent opening the centre's pages", async (t) => {
  const answers = lookup("html");
  answers.set(sql.linkedSitesSql("north.test"), Error("Missing holder"));
  answers.set(sql.hostsSql("north.test", 0), [["north.test"]]);
  const ui = await explore(t, answers);
  await ui.click("Open pages on north.test");
  assert.equal(ui.button("north.test").getAttribute("aria-expanded"), "false");
  assert.equal(ui.calls.length, 3);
});
