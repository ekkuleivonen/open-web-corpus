const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const loader = require("./loader.cjs");
const peer = require("./peer.cjs");

const modules = { "@/lib/control": { control: {} } };
const load = loader(modules);
modules["./html-reader"] = load("@/features/browse/html-reader");
const { excerptAround, similarSql } = load("@/features/browse/surroundings");

function reader(t, html) {
  const { window } = new JSDOM(`<div data-highlight="text">${html}</div>`);
  t.after(() => window.close());
  const root = window.document.querySelector("[data-highlight]");
  const at = (words, ...selectors) =>
    excerptAround(selectors.map((selector) => (selector ? root.querySelector(selector) : root)), root, words);
  return Object.assign((...selectors) => at("", ...selectors), { at, root });
}

test("the excerpt reaches past the highlight to its neighbours, as the page wrote them", (t) => {
  const about = "about ".repeat(40);
  const list = Array.from(
    { length: 60 },
    (_, n) => `<li class="pod"><h3 id="h${n}">Book ${n}</h3><p id="p${n}">$${n} $&amp; ${about}</p></li>`,
  ).join("");
  const excerpt = reader(t, `<section><ol class="shop">${list}</ol></section>`);
  const middle = excerpt("#h30", "#p30");
  assert.ok(middle.length < 5400, String(middle.length));
  assert.ok(middle.startsWith('<ol class="shop">…'));
  assert.ok(middle.endsWith("…</ol>"));
  for (const part of ["Book 29<", "Book 30<", "Book 31<", "$30 $&amp; about"]) assert.ok(middle.includes(part), part);
  assert.ok(excerpt("#h0").startsWith('<ol class="shop"><li class="pod"><h3 id="h0">'));

  const whole = reader(
    t,
    `<main><p id="a">One</p><a href="/x" data-owc-url="/x"><img alt="Cover"></a></main>`,
  );
  const image = whole.root.querySelector("img");
  image.replaceWith(...modules["./html-reader"].readPage(image.outerHTML, "https://x.example/", whole.root.ownerDocument.defaultView).nodes);
  const excerptOfPage = whole("#a");
  for (const part of ["<main>", '<p id="a">One</p>', '<img alt="Cover">', "</main>"]) assert.ok(excerptOfPage.includes(part), part);
  assert.doesNotMatch(excerptOfPage, /owc-/);

  const hiding = reader(t, "<main></main>");
  const written = '<p id="b">Two</p><p hidden="">Three</p><dialog>Four</dialog><dialog open="">Five</dialog>';
  hiding.root.querySelector("main").append(
    ...modules["./html-reader"].readPage(written, "https://x.example/", hiding.root.ownerDocument.defaultView).nodes,
  );
  assert.equal(hiding("#b"), `<main>${written}</main>`);
});

test("the excerpt always holds the highlight, whatever surrounds it", (t) => {
  const size = (text) => Buffer.byteLength(text);
  const long = "字".repeat(3200);
  const apart = reader(t, `<p>${long}</p><h2 id="a">Title</h2><p id="b">Price</p><p>${long}</p>`)("#a", "#b");
  assert.equal(apart, '…<h2 id="a">Title</h2><p id="b">Price</p>…');
  const deep = reader(t, `<main><section><p>${long}</p><h2 id="a">Title</h2></section><p id="b">Price</p></main>`)("#a", "#b");
  assert.equal(deep, '<h2 id="a">Title</h2>…<p id="b">Price</p>');
  const huge = reader(t, `<main><p id="a">Start ${long}</p></main>`)("#a");
  assert.ok(huge.startsWith('<p id="a">Start 字') && huge.endsWith("字…"));
  assert.ok(size(huge) < 5100, String(size(huge)));
  const late = reader(t, `<p id="a">${long}R&amp;D is here</p>`).at("R&D is here", "#a");
  assert.ok(late.startsWith("…字") && late.endsWith("R&amp;D is here</p>"));
  assert.equal(reader(t, "Loose <b>words</b>").at("Loose", null), "Loose <b>words</b>");
  const wide = reader(t, `<section class="${"c".repeat(6000)}"><div><p id="a">One</p></div><p>${long}</p></section>`)("#a");
  assert.equal(wide, '<div><p id="a">One</p></div>');
  const short = reader(t, '<h2 id="a">Title</h2><p id="b">Price</p>')("#a", "#b");
  assert.equal(short, '<h2 id="a">Title</h2><p id="b">Price</p>');
});

test("the search for pages with a similar layout runs on a peer", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const owc = peer(t);
  const page = { url: "https://o'neil.example/a", site: "o'neil.example", captureId: "it's", observedAt: "" };
  for (const table of ["dom", "json"]) owc("sql", peer.empty(`SELECT * FROM (${similarSql(page, table)}) AS found`));
});
