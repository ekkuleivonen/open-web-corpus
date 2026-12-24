const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

const { markPhrases, searchedPhrases, searchedText } = loader({})("@/features/browse/search-words");

function marked(text, input) {
  const html = renderToStaticMarkup(createElement("p", null, markPhrases(text, searchedPhrases(input))));
  return [...html.matchAll(/<mark[^>]*>([^<]*)<\/mark>/g)].map((match) => match[1]);
}

test("only the whole words and phrases a search matched are marked", () => {
  assert.deepEqual(marked("Domain names, domains and subdomain", "domain"), ["Domain"]);
  assert.deepEqual(marked("Terms and conditions", "terms AND conditions"), ["Terms", "and", "conditions"]);
  assert.deepEqual(marked("The privacy notice, not a notice of privacy", '"privacy notice"'), ["privacy notice"]);
  assert.deepEqual(marked("A low price at no cost", "low-cost"), ["low", "cost"]);
  assert.deepEqual(marked("Café CAFÉ cafe", "café"), ["Café", "CAFÉ"]);
  assert.deepEqual(marked("東京都と京都", "京都"), ["京都", "京都"]);
  assert.deepEqual(marked("example.com privacy", "site:example.com privacy"), ["privacy"]);
  assert.equal(searchedText('site:example.com "privacy notice" it\'s "open'), '"privacy notice" it\'s "open"');
});

function results(query, hits) {
  const opened = [];
  const { ResultsList } = loader({
    "@/app/research": { useOptionalResearch: () => ({ openSql: (sql) => opened.push(sql) }) },
    "@/lib/native": {},
    "@/components/ui/button": {
      Button: ({ children, onClick }) => {
        if (JSON.stringify(children).includes("Open in SQL")) onClick({});
        return createElement("button", null, children);
      },
    },
    "@/components/tile-meters": { CoverageStamp: () => null },
    "./history": { displayTitle: (title) => title, formatCoverage: () => ({ metrics: {}, text: "All peers answered." }) },
  })("@/features/browse/results-list");
  const html = renderToStaticMarkup(createElement(ResultsList, { reply: { results: hits }, query, onOpenUrl() {} }));
  return { html, opened };
}

test("a search opens in SQL with its words and sites, and says when it shows only the best matches", () => {
  const hit = (n) => ({ url: `https://a.example/${n}`, site: "a.example", title: "Privacy", format: "html", captures: 1, observedAt: "2026-12-24T12:00:00Z", snippet: "Our privacy notice" });
  const one = results(`site:www.a.example it's "privacy notice"`, [hit(1)]);
  assert.match(one.html, />1 page across 1 site</);
  assert.deepEqual(one.opened, [
    "SELECT url, title, score, snippet\nFROM search('it''s \"privacy notice\"')\nWHERE site IN ('a.example')\nORDER BY score DESC\nLIMIT 50",
  ]);
  assert.doesNotMatch(results("privacy", Array.from({ length: 50 }, (_, n) => hit(n))).html, />50 pages/);
  assert.deepEqual(results("page:a.example/1 privacy", [hit(1)]).opened, []);
  assert.deepEqual(results("site:a.example", [hit(1)]).opened, []);
});
