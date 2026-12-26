const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

const load = loader({});
const selection = load("@/features/browse/selection");

function page(t, html) {
  const { window } = new JSDOM(`<main>${html}</main>`);
  t.after(() => window.close());
  const { document } = window;
  const text = (words) => {
    const walker = document.createTreeWalker(document.body, 4);
    while (walker.nextNode()) {
      const at = walker.currentNode.data.indexOf(words);
      if (at >= 0) return [walker.currentNode, at, at + words.length];
    }
    throw new Error(`${words} is not on the page`);
  };
  return {
    window,
    highlight(from, to = from) {
      const [startNode, start] = text(from);
      const [endNode, , end] = text(to);
      document.getSelection().setBaseAndExtent(startNode, start, endNode, end);
      return selection.readHighlight(document.querySelector("main"), document.getSelection());
    },
  };
}

test("an HTML highlight names the page's own elements and leaves out what the reader added", (t) => {
  const { window } = new JSDOM("");
  t.after(() => window.close());
  const { prepareReadableHtml } = load("@/features/browse/html-reader");
  const reader = prepareReadableHtml(
    `<aside id="side"><ol class="row wide"><li><article class="product_pod">
      <img alt="Cover"><h3><a href="/dune" title="Dune">Du<b>ne</b></a></h3><p class="price_color">£9</p>
    </article></li></ol></aside><p>Outside</p>`,
    "https://books.example/",
    window,
  );
  const ui = page(t, `<div data-highlight="text">${reader}</div><footer>Elsewhere</footer>`);

  const card = { tag: "article", id: null, classes: ["product_pod"] };
  const above = [
    { tag: "aside", id: "side", classes: [] },
    { tag: "ol", id: null, classes: ["row", "wide"] },
    { tag: "li", id: null, classes: [] },
  ];
  assert.deepEqual(ui.highlight("Du", "£9"), [
    {
      kind: "text",
      selectedText: "Du ne £9",
      element: { tag: "a", id: null, classes: [] },
      ancestorPath: [...above, card, { tag: "h3", id: null, classes: [] }],
      commonAncestor: card,
    },
  ]);
  assert.deepEqual(ui.highlight("Cover")[0].element, { tag: "img", id: null, classes: [] });
  assert.deepEqual(ui.highlight("Aside"), []);
  assert.equal(ui.highlight("Aside", "Cover")[0].selectedText, "Cover");
  assert.equal(ui.highlight("£9", "Outside")[0].commonAncestor, null);
  assert.deepEqual(ui.highlight("Outside", "Elsewhere"), []);
});

test("JSON and CSV highlights give the paths and row numbers SQL uses", (t) => {
  const modules = { "@/lib/native": { exportCsv: () => {} }, "@/lib/control": { control: {} } };
  const loadContent = loader(modules);
  for (const name of ["history", "sql", "html-reader", "selection"]) {
    modules[`./${name}`] = loadContent(`@/features/browse/${name}`);
  }
  const { JsonViewer, DelimitedGrid } = loadContent("@/features/browse/content-view");

  const json = page(
    t,
    renderToStaticMarkup(createElement(JsonViewer, { text: '[{"title":"Cook"},{"title":"Baker"}]' })),
  );
  assert.deepEqual(json.highlight("ake"), [
    { kind: "json", path: '[null,"title"]', arrayIndices: [1], raw: '"Baker"' },
  ]);

  const csv = page(
    t,
    renderToStaticMarkup(createElement(DelimitedGrid, { text: "title,price\nDune,£9\nEmma,£7", format: "csv" })),
  );
  assert.deepEqual(csv.highlight("£9", "Emma"), [
    { kind: "csv", rowIndex: 1, columnIndex: 1, value: "£9" },
    { kind: "csv", rowIndex: 2, columnIndex: 0, value: "Emma" },
  ]);
});

test("adding a selection twice keeps one, and the list stops at its limit", () => {
  const cells = Array.from({ length: 30 }, (_, index) => selection.csvSelection(index, 0, "x"));
  assert.equal(selection.addSelections([cells[0]], [selection.csvSelection(0, 0, "x")]).length, 1);
  assert.deepEqual(selection.addSelections(cells.slice(0, 19), cells.slice(19)), cells.slice(0, selection.MAX_SELECTIONS));
});
