const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");
const peer = require("./peer.cjs");

const modules = {};
const load = loader(modules);
modules["./selection"] = load("@/features/browse/selection");
const { readHighlight, jsonSelection, csvSelection } = modules["./selection"];
const { countSql, findTwins, rowsSql } = load("@/features/browse/twins");

const card = (title, price, note = "") =>
  `<li><article class="pod row-123456"><h3><a href="#" title="${title} in full">${title}...</a></h3>
    <p class="price_color">${price}</p>${note}</article></li>`;
const catalogue = `<ul class="menu"><li><a>Home</a></li><li><a>Books</a></li><li><a>Help</a></li><li><a>More</a></li></ul>
  <ol class="row">${card("Dune", "£9")}${card("Emma", "£7", "<p>Signed</p>")}${card("Ulysses", "£8")}</ol>
  <p>Some closing words about the shop.</p>`;

function highlight(t, html, from, to = from) {
  const { window } = new JSDOM(`<main><div data-highlight="text">${html}</div></main>`);
  t.after(() => window.close());
  const { document } = window;
  const text = (words) => {
    const walker = document.createTreeWalker(document.querySelector("main"), 4);
    while (walker.nextNode()) if (walker.currentNode.data.includes(words)) return walker.currentNode;
    throw new Error(`${words} is not on the page`);
  };
  const end = text(to);
  document.getSelection().setBaseAndExtent(text(from), 0, end, end.data.length);
  const read = readHighlight(document.querySelector("main"), document.getSelection());
  return { document, twins: findTwins(read.leaves, read.root, read.selections) };
}

test("one value and a whole item find the same twins, and the highlight becomes the columns", (t) => {
  for (const [from, to, columns] of [
    ["Dune", "£9", ["title", "price_color"]],
    ["£7", "£7", ["price"]],
    ["Emma", "Signed", ["title", "price", "text"]],
  ]) {
    const { twins, document } = highlight(t, catalogue, from, to);
    assert.equal(twins.count, 3, from);
    assert.ok(twins.elements.every((element) => document.querySelector("ol").contains(element)));
    assert.deepEqual(twins.columns.map((column) => column.name), columns.map((name) => (name === "price_color" ? "price" : name)));
  }
  assert.equal(highlight(t, catalogue, "Dune").twins.columns[0].value, "Dune in full");
  assert.doesNotMatch(highlight(t, catalogue, "Dune").twins.sql("s"), /123456/);
});

test("words around a value stay out of its column, and a word marked inside a value stays in", (t) => {
  const quotes = [1, 2, 3].map((n) => `<div class="quote"><span class="text">Said <b>${n}</b></span><span>by <small class="author">Writer ${n}</small> (about)</span></div>`);
  const { twins } = highlight(t, quotes.join(""), "Said", "Writer 1");
  assert.deepEqual(twins.columns, [{ name: "text", value: "Said 1" }, { name: "author", value: "Writer 1" }]);
});

test("a table groups its own rows, a fact table means the same fact on other pages, and prose offers nothing", (t) => {
  const rows = [1, 2, 3].map((n) => `<tr><td>City ${n}</td><td>${n}00</td></tr>`).join("");
  const table = `<table><tr><th>City</th><th>People (2026)</th></tr>${rows}</table><table>${rows.replaceAll("City", "Town")}</table>`;
  const city = highlight(t, table, "City 2", "200").twins;
  assert.equal(city.count, 3);
  assert.deepEqual(city.columns.map((column) => column.name), ["city", "people_2026"]);

  const facts = "<table><tr><th>UPC</th><td>00bf</td></tr><tr><th>Tax</th><td>£0</td></tr><tr><th>Type</th><td>Book</td></tr></table>";
  const fact = highlight(t, facts, "00bf").twins;
  assert.equal(fact.count, null);
  assert.deepEqual(fact.columns, [{ name: "upc", value: "00bf" }]);

  assert.equal(highlight(t, `<p>${"A long paragraph. ".repeat(20)}</p>`, "A long").twins, null);
});

test("names and values from a page cannot change the SQL", (t) => {
  const evil = [1, 2, 3].map((n) => `<li class="x'y"><b class="a'); DROP">it's ${n}</b></li>`).join("");
  const { twins } = highlight(t, `<ul>${evil}</ul>`, "it's 2");
  const sql = twins.sql("o'neil.example");
  const outside = `${sql}${rowsSql(sql, "https://o'neil.example/", twins.columns)}`.replace(/'(?:[^']|'')*'/g, "");
  assert.doesNotMatch(outside, /DROP|neil|it's|y"/);
  assert.match(sql, /o''neil/);
});

test("the SQL runs on a peer for HTML, single pages, JSON and CSV", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const owc = peer(t);
  const json = findTwins([], new JSDOM("<div></div>").window.document.querySelector("div"), [
    jsonSelection(["jobs", 3, "title"], "Cook"),
    jsonSelection(["jobs", 3, "pay", "from"], 12),
  ]);
  assert.deepEqual(json.columns, [{ name: "title", value: "Cook" }, { name: "from", value: "12" }]);
  assert.match(json.sql("s"), /array_slice\(j\.array_indices, 1, 1\)/);
  const { document } = new JSDOM('<div><table><tr><td data-selection="1">a</td><td data-selection="2">b</td></tr></table></div>').window;
  const csv = findTwins([document.querySelector("td")], document.querySelector("div"), [csvSelection(4, 1, "b")]);
  assert.deepEqual(csv.columns, [{ name: "col_2", value: "b" }]);
  for (const twins of [
    highlight(t, catalogue, "Dune", "£9").twins,
    highlight(t, "<div class='main'><h1>It's Dune</h1><p class='price'>£9</p></div>", "Dune", "£9").twins,
    json,
    csv,
  ]) {
    const sql = twins.sql("o'neil.example");
    for (const query of [rowsSql(sql, "https://o'neil.example/", twins.columns), countSql(sql, "https://o'neil.example/")]) {
      owc("sql", peer.empty(query));
    }
    owc("view", "save", "found", sql, "--replace");
  }
});
