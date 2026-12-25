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

function results(query, hits, options = {}) {
  const opened = [];
  const crawls = [];
  const agents = [];
  const operational = [];
  const reply = {
    mode: "search",
    results: hits,
    answered: 1,
    expected: 1,
    capturesReady: options.capturesReady ?? hits.length,
    capturesArchived: options.capturesArchived ?? hits.length,
    indexingUncertain: false,
    missing: [],
    coverage: "1/1 indexers answered",
  };
  const { ResultsList } = loader({
    "@/app/research": {
      useOptionalResearch: () => ({
        scope: { generation: 1, networkId: "net-1" },
        openSql: (sql) => opened.push(sql),
        openAgent: (opts) => agents.push(opts),
        openOperational: (view) => operational.push(view),
      }),
    },
    "@/app/session": {
      openNewCrawl: (scope, initial) => crawls.push({ scope, initial }),
    },
    "@/components/icons/agent-icon": { AgentIcon: () => null },
    "@/lib/native": {},
    "@/components/ui/button": {
      Button: ({ children, onClick }) => {
        const text = JSON.stringify(children);
        if (text.includes("Open in SQL")) onClick({});
        if (options.click && text.includes(options.click)) onClick({});
        return createElement("button", null, children);
      },
    },
    "@/components/tile-meters": { CoverageStamp: () => null },
    "./history": { displayTitle: (title) => title, formatCoverage: () => ({ metrics: {}, text: "All peers answered." }) },
  })("@/features/browse/results-list");
  const html = renderToStaticMarkup(createElement(ResultsList, { reply, query, solo: Boolean(options.solo), onOpenUrl() {} }));
  return { html, opened, crawls, agents, operational };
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

test("zero-result search offers crawl, agent and solo-only join actions with accurate copy", () => {
  const soloEmpty = results("hello", [], { solo: true, capturesReady: 1, capturesArchived: 1 });
  assert.match(soloEmpty.html, /Start a crawl/);
  assert.match(soloEmpty.html, /Ask Agent/);
  assert.match(soloEmpty.html, /Join a network/);
  assert.match(soloEmpty.html, /Searching only this computer/);
  assert.match(soloEmpty.html, /other peers have already captured/);
  assert.match(soloEmpty.html, /1 archived capture/);
  assert.doesNotMatch(soloEmpty.html, /Try fewer/);

  const networkEmpty = results("ai training", [], { solo: false, capturesReady: 25, capturesArchived: 25 });
  assert.match(networkEmpty.html, /Start a crawl/);
  assert.match(networkEmpty.html, /Ask Agent/);
  assert.doesNotMatch(networkEmpty.html, /Join a network/);
  assert.doesNotMatch(networkEmpty.html, /Searching only this computer/);
  assert.match(networkEmpty.html, /Try fewer words/);

  const startSite = results("site:books.toscrape.com hello", [], { click: "Start a crawl", capturesReady: 1, capturesArchived: 1 });
  assert.deepEqual(startSite.crawls, [
    { scope: { generation: 1, networkId: "net-1" }, initial: { pattern: "", from: "books.toscrape.com", limit: null } },
  ]);

  const startPattern = results("pattern:books.toscrape.com/catalogue/* hello", [], { click: "Start a crawl" });
  assert.deepEqual(startPattern.crawls[0].initial, { pattern: "books.toscrape.com/catalogue/*", from: null, limit: null });

  const asked = results("hello", [], { click: "Ask Agent", capturesReady: 1, capturesArchived: 1 });
  assert.equal(asked.agents.length, 1);
  assert.equal(asked.agents[0].send, true);
  assert.match(asked.agents[0].draft, /"hello"/);
  assert.match(asked.agents[0].draft, /1 of 1 archived captures/);

  const joined = results("hello", [], { solo: true, click: "Join a network", capturesReady: 1, capturesArchived: 1 });
  assert.deepEqual(joined.operational, ["network"]);
});
