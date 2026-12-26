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
    assert.equal(twins.alike.length > 0 && twins.alike.every((element) => document.querySelector("ol").contains(element)), true);
    assert.ok(twins.alike.every((element) => !twins.picked.includes(element)));
    assert.deepEqual(twins.columns.map((column) => column.name), columns.map((name) => (name === "price_color" ? "price" : name)));
  }
  assert.equal(highlight(t, catalogue, "Dune").twins.columns[0].value, "Dune in full");
  assert.doesNotMatch(highlight(t, catalogue, "Dune").twins.sql("s"), /123456/);
});

test("words around a value stay out of its column, and a word marked inside a value stays in", (t) => {
  const quotes = [1, 2, 3].map((n) => `<div class="quote"><span class="text">Said <b>${n}</b></span><span>by <small class="author">Writer ${n}</small> (about)</span></div>`);
  const { twins } = highlight(t, quotes.join(""), "Said", "Writer 1");
  assert.deepEqual(twins.columns, [{ name: "text", value: "Said 1" }, { name: "author", value: "Writer 1" }]);
  const shop = [1, 2, 3].map((n) => `<li><h3>Book ${n}</h3><div class="buy"><p class="price">£${n}</p><p class="stock">In</p>Add to basket now</div></li>`);
  const several = highlight(t, `<ul>${shop.join("")}</ul>`, "Book 1", "Book 3").twins;
  assert.deepEqual(several.columns.map((column) => column.value), ["Book 1", "£1", "In"]);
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

test("the SQL selects the marked things and nothing else on the page", (t) => {
  const picks = (html, from, to) => {
    const { twins, document } = highlight(t, html, from, to);
    const selectors = [...twins.sql("s").matchAll(/css\(d\.node_index, '([^']*)'\)/g)].map((match) => match[1]);
    const root = document.querySelector("[data-highlight]");
    const [record, ...fields] = selectors;
    return {
      twins,
      records: [...root.querySelectorAll(record)],
      marked: (records) => records.length === twins.count && [...twins.picked, ...twins.alike].every((cell) => records.some((one) => one.contains(cell))),
      first: fields.slice(0, twins.columns.length).map((field) => {
        const cell = [...root.querySelectorAll(field)].find((element) => twins.picked.includes(element));
        return cell.textContent.trim();
      }),
    };
  };
  const plain = picks("<ul><li>Apple</li><li>Orange</li><li>Pear</li></ul>", "Orange");
  assert.ok(plain.marked(plain.records));
  assert.deepEqual(plain.first, ["Orange"]);

  const towns = (name) => `<table>${[1, 2, 3].map((n) => `<tr><td>${name} ${n}</td><td>${n}</td></tr>`).join("")}</table>`;
  const city = picks(towns("City") + towns("Town"), "Town 2");
  assert.ok(city.marked(city.records));
  assert.equal(city.twins.count, 3);

  const pairs = [1, 2, 3].map((n) => `<article><p><span>A${n}</span></p><p><span>B${n}</span></p></article>`).join("");
  assert.deepEqual(picks(pairs, "A2", "B2").first, ["A2", "B2"]);
  assert.deepEqual(picks(pairs, "A1", "B3").first, ["A1", "B1"]);
});

test("odd class names, long values and huge highlights still work", (t) => {
  const odd = [1, 2, 3].map((n) => `<li class="-1 md:w/2 é"><b>${n}!</b></li>`).join("");
  assert.equal(highlight(t, `<ul>${odd}</ul>`, "2!").twins.count, 3);
  const root = new JSDOM("<div></div>").window.document.querySelector("div");
  assert.equal(findTwins([], root, [jsonSelection([0, "text"], "x".repeat(9000))]).columns.length, 1);
  const long = Array.from({ length: 1500 }, (_, n) => `<li>Item ${n}</li>`).join("");
  const started = performance.now();
  assert.equal(highlight(t, `<ul>${long}</ul>`, "Item 0", "Item 1499").twins.count, 1500);
  assert.ok(performance.now() - started < 4000);
  assert.equal(highlight(t, "<p>A short remark.</p>", "A short").twins, null);
});

test("names and values from a page cannot change the SQL", (t) => {
  const evil = [1, 2, 3].map((n) => `<li class="x'y"><b class="a'); DROP">it's ${n}</b></li>`).join("");
  const { twins } = highlight(t, `<ul>${evil}</ul>`, "it's 2");
  const sql = twins.sql("o'neil.example");
  const outside = `${sql}${rowsSql(sql, "https://o'neil.example/", twins.columns, true)}`.replace(/'(?:[^']|'')*'/g, "");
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
    for (const query of [rowsSql(sql, "https://o'neil.example/", twins.columns, true), rowsSql(sql, "https://o'neil.example/", [], false), countSql(sql, "https://o'neil.example/")]) {
      owc("sql", peer.empty(query));
    }
    owc("view", "save", "found", sql, "--replace");
  }
});
