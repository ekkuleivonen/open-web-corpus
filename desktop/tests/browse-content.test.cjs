const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement, useState } = require("react");
const loader = require("./loader.cjs");

function makeCaptureRow(overrides = {}) {
  const row = {
    id: "cap-1",
    observedAt: "2026-12-20T10:00:00Z",
    httpStatus: 200,
    flagged: false,
    flags: "[]",
    redirectUrl: null,
    mediaType: "text/html",
    format: "html",
    responseTime: 142,
    byteLength: 4096,
    hasBody: true,
    contentSha256: "sha-latest",
    requestedUrl: "https://acme.example/pricing?ref=nav",
    peer: "peer-secret-999",
    fleetId: "fleet-secret-777",
    previousHash: "sha-older",
    ...overrides,
  };
  return [
    row.id,
    row.observedAt,
    row.httpStatus,
    row.flagged,
    row.flags,
    row.redirectUrl,
    row.mediaType,
    row.format,
    row.responseTime,
    row.byteLength,
    row.hasBody,
    row.contentSha256,
    row.requestedUrl,
    row.peer,
    row.fleetId,
    row.previousHash,
  ];
}

function loadBrowse(imports = {}) {
  const map = {
    "@tanstack/react-router": {
      useNavigate: () => () => {},
      useRouterState: ({ select }) => select({ location: { pathname: "/browse" } }),
    },
    ...imports,
  };
  const load = loader(map);
  const resizable = load("@/components/layout/resizable");
  map["./column-widths"] = load("@/components/column-widths");
  map["./resizable"] = resizable;
  map["./layout/resizable"] = resizable;
  map["@/components/layout/resizable"] = resizable;
  map["@/components/data-table"] = load("@/components/data-table");
  for (const name of [
    "history",
    "fetch-now",
    "sql",
    "html-reader",
    "timeline",
    "content-view",
    "links-layout",
    "links-graph",
    "links-view",
    "rows-view",
    "capture-menu",
    "page-view",
  ]) {
    const mod = load(`@/features/browse/${name}`);
    map[`./${name}`] = mod;
    map[`@/features/browse/${name}`] = mod;
  }
  return map;
}

function menuStubs() {
  return {
    "@/components/ui/dropdown-menu": {
      DropdownMenu: ({ children }) => createElement("div", { "data-stub": "dropdown" }, children),
      DropdownMenuTrigger: ({ children }) => children,
      DropdownMenuContent: ({ children }) => createElement("div", { role: "menu" }, children),
      DropdownMenuItem: ({ children, onSelect }) =>
        createElement("button", { type: "button", role: "menuitem", onClick: () => onSelect?.() }, children),
    },
    "@/components/ui/dialog": {
      Dialog: ({ open, children }) => (open ? createElement("div", { role: "dialog" }, children) : null),
      DialogContent: ({ children }) => createElement("div", null, children),
      DialogHeader: ({ children }) => createElement("div", null, children),
      DialogTitle: ({ children }) => createElement("h2", null, children),
      DialogDescription: ({ children }) => createElement("p", null, children),
    },
  };
}

async function mountPageView(t, { hit, sqlHandler, requestCrawl, renderTab, initialTab = "content", extraImports = {}, fetchOptions }) {
  const { window } = new JSDOM("<!doctype html><html><body><main></main></body></html>", {
    url: "http://localhost/",
  });
  global.window = window;
  global.document = window.document;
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

  const scope = { generation: 2, networkId: "atlas" };
  const sqlCalls = [];
  const openedUrls = [];
  const crawls = [];

  const control = {
    sql: async (sql, signal, callScope) => {
      sqlCalls.push({ sql, scope: callScope });
      return sqlHandler(sql, signal, callScope);
    },
    requestCrawl: async (callScope, request) => {
      crawls.push({ scope: callScope, request });
      if (requestCrawl) return requestCrawl(callScope, request);
    },
  };

  const modules = loadBrowse({
    "@/lib/control": { control },
    ...extraImports,
  });
  const { PageView } = modules["@/features/browse/page-view"];
  const resolvedRenderTab = typeof renderTab === "function" && renderTab.length === 1 && renderTab.name === "makeRenderTab"
    ? renderTab(modules)
    : renderTab;

  function Host({ currentHit }) {
    const [tab, setTab] = useState(initialTab);
    return createElement(PageView, {
      scope,
      hit: currentHit,
      tab,
      onTabChange: setTab,
      onOpenUrl: (url) => openedUrls.push(url),
      onRefresh: () => {},
      fetchOptions,
      renderTab: resolvedRenderTab,
    });
  }

  const render = (nextHit = hit) =>
    act(async () => {
      root.render(createElement(QueryClientProvider, { client }, createElement(Host, { currentHit: nextHit })));
    });

  await render();

  const button = (label) => {
    const match = [...document.querySelectorAll("button")].find(
      (b) => b.getAttribute("aria-label") === label || b.textContent.trim() === label,
    );
    assert.ok(match, `Missing button "${label}" in: ${document.body.textContent}`);
    return match;
  };
  const click = (label) => act(async () => button(label).click());

  return {
    scope,
    window,
    sqlCalls,
    openedUrls,
    crawls,
    modules,
    render,
    button,
    click,
    text: () => document.body.textContent,
  };
}

test("timelineSql, parseTimelineCapture, defaultCapture and documentContentSql handle change states and quoting", () => {
  const sql = loader({})("@/features/browse/sql");

  const query = sql.timelineSql("acme.example", "https://acme.example/it's", 50);
  assert.match(query, /WHERE site = 'acme\.example' AND url = 'https:\/\/acme\.example\/it''s'/);
  assert.match(query, /ORDER BY observed_at DESC, capture_id/);
  assert.match(query, /LIMIT 51 OFFSET 50/);
  assert.match(query, /lead\(content_sha256\) OVER \(ORDER BY observed_at DESC, capture_id\) AS previous_hash/);

  const docQuery = sql.documentContentSql("acme.example", "cap-42");
  assert.match(docQuery, /SELECT d\.text, d\.parse_error/);
  assert.match(docQuery, /FROM captures c/);
  assert.match(docQuery, /JOIN documents d USING \(capture_id\)/);
  assert.match(docQuery, /WHERE c\.site = 'acme\.example' AND c\.capture_id = 'cap-42'/);
  assert.match(docQuery, /LIMIT 1/);

  const flagged429 = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-4",
      httpStatus: 429,
      flagged: true,
      flags: '["blocked","http_error"]',
      contentSha256: "sha-block",
      previousHash: "sha-v2",
    }),
  );
  const redirect301 = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-3b",
      httpStatus: 301,
      flagged: false,
      flags: "[]",
      redirectUrl: "https://acme.example/new-pricing",
      hasBody: false,
      contentSha256: null,
      previousHash: "sha-v2",
    }),
  );
  const noResponse = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-3a",
      httpStatus: null,
      flagged: true,
      flags: '["network_error"]',
      hasBody: false,
      contentSha256: null,
      previousHash: "sha-v2",
    }),
  );
  const changed = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-3",
      contentSha256: "sha-v2",
      previousHash: "sha-v1",
    }),
  );
  const same = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-2",
      contentSha256: "sha-v1",
      previousHash: "sha-v1",
    }),
  );
  const first = sql.parseTimelineCapture(
    makeCaptureRow({
      id: "cap-1",
      contentSha256: "sha-v1",
      previousHash: null,
    }),
  );

  assert.equal(flagged429.change, "flagged");
  assert.deepEqual(flagged429.flags, ["blocked", "http_error"]);
  assert.equal(redirect301.change, "flagged");
  assert.equal(noResponse.change, "flagged");
  assert.equal(changed.change, "changed");
  assert.equal(same.change, "same");
  assert.equal(first.change, "first");

  assert.equal(
    sql.defaultCapture([flagged429, redirect301, noResponse, changed, same, first]).id,
    "cap-3",
  );
  assert.equal(sql.defaultCapture([flagged429, redirect301, noResponse]).id, "cap-4");
  assert.equal(sql.defaultCapture([]), null);
});

test("prepareReadableHtml strips unsafe elements, neutralises images offline, folds landmarks and menus safely, and resolves links", () => {
  const { prepareReadableHtml } = loader({})("@/features/browse/html-reader");
  const { window } = new JSDOM("<!doctype html><html><body></body></html>");
  const menuItems = Array.from({ length: 35 }, (_, i) => `<li><a href="/cat/${i}">Category ${i}</a></li>`).join("");
  const bookGridItems = Array.from(
    { length: 35 },
    (_, i) =>
      `<li><article class="product_pod"><h3><a href="catalogue/book-${i}.html">Book ${i}</a></h3><p class="price_color">£12.00</p></article></li>`,
  ).join("");

  const rawHtml = `<!doctype html>
  <html>
    <head>
      <title>Ignored title</title>
      <link rel="stylesheet" href="https://cdn.example/style.css">
      <meta http-equiv="refresh" content="0;url=https://evil.example">
      <base href="https://evil.example/">
      <style>body { display: none; }</style>
    </head>
    <body>
      <header class="site-bar"><a href="/">Site Home</a><a href="/login">Sign in</a></header>
      <header class="article-head"><h1>Wikipedia Article</h1></header>
      <nav><a href="/docs">Docs</a><a href="/blog">Blog</a></nav>
      <aside><p>Sidebar note</p></aside>
      <ul class="category-menu">${menuItems}</ul>
      <main>
        <p style="color:red" onclick="alert(1)">Welcome to <a href="/about" ping="https://track.example">About</a> and <a href="javascript:alert(1)">Bad JS</a> and <a href="data:text/html,hi">Bad Data</a>.</p>
        <img src="https://cdn.example/hero.jpg" srcset="https://cdn.example/hero-2x.jpg 2x" alt="Mountain view" onerror="alert(1)">
        <img src="https://tracker.example/pixel.gif" alt="">
        <img src="https://tracker.example/no-alt.gif">
        <script>window.pwned = true;</script>
        <iframe src="https://evil.example/frame"></iframe>
        <svg><circle r="10"></circle><script>alert(2)</script></svg>
        <video src="https://cdn.example/v.mp4"><source src="https://cdn.example/v.webm"></video>
        <audio src="https://cdn.example/a.mp3"></audio>
        <canvas>fallback</canvas>
        <object data="https://evil.example/a.swf"></object>
        <embed src="https://evil.example/b.swf">
        <form action="https://evil.example/submit"><input type="text" value="secret"><button>Submit</button></form>
        <ol class="books-grid">${bookGridItems}</ol>
      </main>
      <footer><p>Copyright Acme</p></footer>
    </body>
  </html>`;

  const prepared = prepareReadableHtml(rawHtml, "https://acme.example/docs/intro", window);
  const parsed = new JSDOM(`<body>${prepared}</body>`).window.document.body;

  assert.equal(parsed.querySelectorAll("script, style, iframe, object, embed, link, meta, base, form, input, button, svg, canvas, video, audio, source, img").length, 0);
  assert.doesNotMatch(prepared, /cdn\.example|tracker\.example|evil\.example|onclick|onerror|style=|srcset=|ping=|javascript:/i);

  const placeholders = [...parsed.querySelectorAll(".owc-img-placeholder")];
  assert.equal(placeholders.length, 1);
  assert.equal(placeholders[0].textContent, "Mountain view");
  assert.equal(placeholders[0].getAttribute("role"), "img");
  assert.equal(placeholders[0].getAttribute("aria-label"), "Mountain view");

  const foldedSummaries = [...parsed.querySelectorAll("details.owc-folded > summary")].map((el) => el.textContent);
  assert.deepEqual(foldedSummaries, ["Header", "Navigation", "Aside", "Links (35)", "Footer"]);

  const h1 = parsed.querySelector("h1");
  assert.ok(h1);
  assert.equal(h1.textContent, "Wikipedia Article");
  assert.ok(h1.closest("details.owc-folded") === null);

  const grid = parsed.querySelector("ol");
  assert.ok(grid);
  assert.ok(grid.closest("details.owc-folded") === null);
  assert.equal(grid.querySelectorAll("article").length, 35);

  const aboutLink = [...parsed.querySelectorAll("a")].find((a) => a.textContent === "About");
  assert.equal(aboutLink.getAttribute("href"), "https://acme.example/about");
  assert.equal(aboutLink.getAttribute("data-owc-url"), "https://acme.example/about");

  const bookLink = [...parsed.querySelectorAll("a")].find((a) => a.textContent === "Book 0");
  assert.equal(bookLink.getAttribute("href"), "https://acme.example/docs/catalogue/book-0.html");
  assert.equal(bookLink.getAttribute("data-owc-url"), "https://acme.example/docs/catalogue/book-0.html");

  const badJs = [...parsed.querySelectorAll("a")].find((a) => a.textContent === "Bad JS");
  assert.equal(badJs.getAttribute("href"), null);
  assert.equal(badJs.getAttribute("data-owc-url"), null);

  const badData = [...parsed.querySelectorAll("a")].find((a) => a.textContent === "Bad Data");
  assert.equal(badData.getAttribute("href"), null);

  window.close();
});

test("Timeline rail renders dot kinds without fleet or peer IDs, skips flagged default, switches captures, paginates and handles errors", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 4,
    snippet: null,
  };

  const page0Rows = [
    makeCaptureRow({
      id: "cap-flagged",
      observedAt: "2026-12-20T12:00:00Z",
      httpStatus: 429,
      flagged: true,
      flags: '["blocked"]',
      contentSha256: "sha-block",
      previousHash: "sha-v2",
      peer: "peer-should-stay-hidden",
      fleetId: "fleet-should-stay-hidden",
    }),
    makeCaptureRow({
      id: "cap-latest",
      observedAt: "2026-12-20T10:00:00Z",
      httpStatus: 200,
      contentSha256: "sha-v2",
      previousHash: "sha-v1",
    }),
    makeCaptureRow({
      id: "cap-same",
      observedAt: "2026-12-19T10:00:00Z",
      httpStatus: 200,
      contentSha256: "sha-v1",
      previousHash: "sha-v1",
    }),
    ...Array.from({ length: 48 }, (_, index) =>
      makeCaptureRow({
        id: `cap-old-${index}`,
        observedAt: `2026-12-18T00:00:${String(59 - index).padStart(2, "0")}Z`,
        httpStatus: 200,
        contentSha256: `sha-old-${index}`,
        previousHash: `sha-old-${index + 1}`,
      }),
    ),
  ];

  const page1Rows = [
    makeCaptureRow({
      id: "cap-first",
      observedAt: "2025-10-19T11:30:00Z",
      httpStatus: 200,
      contentSha256: "sha-first",
      previousHash: null,
    }),
  ];

  const tabCaptures = [];
  const ui = await mountPageView(t, {
    hit,
    renderTab: function makeRenderTab(modules) {
      const { ContentView } = modules["@/features/browse/content-view"];
      return ({ scope, capture, tab, onOpenUrl }) => {
        tabCaptures.push({ id: capture.id, tab });
        if (tab === "content") {
          return createElement(ContentView, {
            scope,
            site: hit.site,
            url: hit.url,
            capture,
            onOpenUrl,
          });
        }
        return createElement("div", { "data-tab-capture": capture.id }, `Tab ${tab} for ${capture.id}`);
      };
    },
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        return { rows: page0Rows, coverage: "2/2 indexers answered", indexingUncertain: false };
      }
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 50)) {
        return { rows: page1Rows, coverage: "2/2 indexers answered", indexingUncertain: false };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-latest")) {
        return {
          rows: [['<main><p>Current pricing is £19/mo. <a href="/terms">Read terms</a></p></main>', null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-same")) {
        return {
          rows: [['<main><p>Older pricing was £15/mo.</p></main>', null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-flagged")) {
        return {
          rows: [["<p>Rate limited by origin</p>", null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  const aside = document.querySelector('aside[aria-label="Capture timeline"]');
  assert.ok(aside);
  assert.doesNotMatch(aside.textContent, /peer-should-stay-hidden|fleet-should-stay-hidden|peer-secret-999|fleet-secret-777/);
  assert.match(aside.textContent, /Timeline/);
  assert.match(aside.textContent, /429 · Blocked/);
  assert.match(aside.textContent, /Latest/);
  assert.match(aside.textContent, /Same/);
  const latestTime = aside.querySelector("li time");
  assert.ok(latestTime);
  assert.doesNotMatch(latestTime.textContent, /2026|UTC|GMT/);
  const captured = new Date(latestTime.getAttribute("datetime"));
  assert.match(latestTime.textContent, new RegExp(`${String(captured.getHours()).padStart(2, "0")}:${String(captured.getMinutes()).padStart(2, "0")}$`));

  const dots = [...aside.querySelectorAll("[data-timeline-dot]")].map((el) => el.getAttribute("data-timeline-dot"));
  assert.equal(dots[0], "flagged");
  assert.equal(dots[1], "changed");
  assert.equal(dots[2], "same");

  assert.match(ui.text(), /200 OK/);
  assert.match(ui.text(), /Current pricing is £19\/mo/);

  const link = document.querySelector(".owc-reader a");
  assert.ok(link);
  await act(async () => link.click());
  assert.deepEqual(ui.openedUrls, ["https://acme.example/terms"]);

  const sameButton = [...aside.querySelectorAll("li button")].find((b) => b.textContent.includes("Same"));
  await act(async () => sameButton.click());
  assert.match(ui.text(), /Older pricing was £15\/mo/);

  await ui.click("Links");
  assert.match(ui.text(), /Tab links for cap-same/);

  await ui.click("Load more");
  assert.match(aside.textContent, /First/);
  const loadedTimes = [...aside.querySelectorAll("li time")].map((el) => el.textContent);
  assert.ok(loadedTimes.some((text) => text.includes("2025") && !text.includes("UTC")), `Expected cross-year timestamp in ${loadedTimes.join(" | ")}`);

  await ui.click("Capture now");
  assert.deepEqual(ui.crawls, [
    {
      scope: ui.scope,
      request: {
        pattern: "https://acme.example/pricing",
        from: "https://acme.example/pricing",
        limit: 1,
      },
    },
  ]);
});

test("parseDelimited and DelimitedGrid handle CSV and TSV quotes, newlines, col 1..N headers without assuming a header row, and pagination", async (t) => {
  const { window } = new JSDOM("<!doctype html><html><body><main></main></body></html>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const modules = loadBrowse({ "@/lib/control": { control: {} } });
  const { parseDelimited, DelimitedGrid } = modules["@/features/browse/content-view"];

  assert.deepEqual(
    parseDelimited('"alpha, one","say ""hi""","line1\nline2"\r\nbeta,2,3\n', ","),
    [
      ["alpha, one", 'say "hi"', "line1\nline2"],
      ["beta", "2", "3"],
    ],
  );
  assert.deepEqual(parseDelimited("a\tb\tc\n1\t\"x\ty\"\t3\n", "\t"), [
    ["a", "b", "c"],
    ["1", "x\ty", "3"],
  ]);

  const manyRows = Array.from({ length: 205 }, (_, i) => `val-${i},second-${i}`).join("\n");
  await act(async () => {
    root.render(createElement(DelimitedGrid, { text: manyRows, format: "csv" }));
  });

  const headers = [...document.querySelectorAll("thead th:not([aria-hidden])")].map((th) => th.textContent.trim());
  assert.deepEqual(headers, ["#", "col 1", "col 2"]);
  const firstRowCells = [...document.querySelectorAll("tbody tr:first-child > :not([aria-hidden])")].map((el) => el.textContent.trim());
  assert.deepEqual(firstRowCells, ["1", "val-0", "second-0"]);
  assert.match(document.body.textContent, /Rows 1–200 of 205/);

  const nextBtn = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Next");
  await act(async () => nextBtn.click());
  assert.match(document.body.textContent, /Rows 201–205 of 205/);
  assert.match(document.body.textContent, /val-204/);
});

test("JsonViewer renders collapsible syntax tree, caps large arrays, and falls back cleanly on malformed JSON", async (t) => {
  const { window } = new JSDOM("<!doctype html><html><body><main></main></body></html>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  const modules = loadBrowse({ "@/lib/control": { control: {} } });
  const { JsonViewer } = modules["@/features/browse/content-view"];

  const big = {
    name: "Acme",
    active: true,
    count: 42,
    note: null,
    items: Array.from({ length: 120 }, (_, i) => i),
  };

  await act(async () => {
    root.render(createElement(JsonViewer, { text: JSON.stringify(big) }));
  });

  assert.match(document.body.textContent, /"name":"Acme"/);
  assert.doesNotMatch(document.body.textContent, /"name" :/);
  assert.match(document.body.textContent, /true/);
  assert.match(document.body.textContent, /42/);
  assert.match(document.body.textContent, /null/);
  assert.match(document.body.textContent, /Show 20 more \(20 remaining\)/);

  const rootBranch = document.querySelector('[data-json-branch="object"]');
  assert.ok(rootBranch);
  const rootChildren = rootBranch.querySelector(":scope > [data-json-children]");
  const rootClose = rootBranch.querySelector(":scope > [data-json-close]");
  assert.ok(rootChildren);
  assert.ok(rootClose);
  assert.equal(rootClose.textContent.trim(), "}");
  assert.equal(rootChildren.contains(rootClose), false);

  const collapseBtn = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Collapse all");
  await act(async () => collapseBtn.click());
  assert.doesNotMatch(document.body.textContent, /"Acme"/);
  assert.match(document.body.textContent, /5 keys/);

  const expandBtn = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Expand all");
  await act(async () => expandBtn.click());
  assert.match(document.body.textContent, /"Acme"/);

  await act(async () => {
    root.render(createElement(JsonViewer, { text: '{"broken": [1, 2' }));
  });
  assert.match(document.body.textContent, /Malformed JSON/);
  assert.match(document.body.textContent, /\{"broken": \[1, 2/);
});

test("ContentView handles redirect, flagged with kept body, parse_error notice, and uncertain coverage honestly", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/old",
    site: "acme.example",
    title: "Old Page",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 2,
    snippet: null,
  };

  const rows = [
    makeCaptureRow({
      id: "cap-redir",
      observedAt: "2026-12-20T12:00:00Z",
      httpStatus: 301,
      flagged: false,
      flags: "[]",
      redirectUrl: "https://acme.example/new",
      hasBody: false,
      contentSha256: null,
      previousHash: "sha-block",
    }),
    makeCaptureRow({
      id: "cap-blocked",
      observedAt: "2026-12-20T11:00:00Z",
      httpStatus: 429,
      flagged: true,
      flags: '["blocked","http_error"]',
      responseTime: 320,
      hasBody: true,
      contentSha256: "sha-block",
      previousHash: null,
    }),
  ];

  const ui = await mountPageView(t, {
    hit,
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        return { rows, coverage: "1/2 indexers answered", indexingUncertain: true };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-blocked")) {
        return {
          rows: [["<p>Slow down please</p>", "document_malformed"]],
          coverage: "1/2 indexers answered",
          indexingUncertain: true,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /301 Redirect/);
  assert.match(ui.text(), /https:\/\/acme\.example\/new/);
  assert.match(ui.text(), /No response body was kept for this capture\./);
  assert.match(ui.text(), /1\/2 indexers answered/);
  assert.equal(
    ui.sqlCalls.some((call) => call.sql.includes("cap-redir") && call.sql.includes("documents")),
    false,
  );

  await ui.click("Open redirect target");
  assert.deepEqual(ui.openedUrls, ["https://acme.example/new"]);

  const aside = document.querySelector('aside[aria-label="Capture timeline"]');
  const blockedBtn = [...aside.querySelectorAll("li button")].find((b) => b.textContent.includes("429 · Blocked"));
  await act(async () => blockedBtn.click());

  assert.match(ui.text(), /429 Too Many Requests/);
  assert.match(ui.text(), /Blocked/);
  assert.match(ui.text(), /HTTP error/);
  assert.match(ui.text(), /320 ms/);
  assert.doesNotMatch(ui.text(), /Slow down please/);

  await ui.click("View kept response");
  assert.match(ui.text(), /Parser reported document_malformed/);
  assert.match(ui.text(), /Slow down please/);
});

test("Page actions menu opens Original source and Capture details dialogs backed by SQL", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/guide",
    site: "acme.example",
    title: "Acme Guide",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };

  let copiedText = null;
  const captureRow = makeCaptureRow({
    id: "cap-guide-1",
    observedAt: "2026-12-20T10:00:00Z",
    httpStatus: 200,
    mediaType: "text/html; charset=utf-8",
    format: "html",
    responseTime: 88,
    byteLength: 1024,
    hasBody: true,
    contentSha256: "abcdef0123456789",
    requestedUrl: "https://acme.example/guide#top",
    peer: "peer-xyz-123",
    fleetId: "fleet-abc-456",
    previousHash: null,
  });

  const ui = await mountPageView(t, {
    hit,
    extraImports: menuStubs(),
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        return { rows: [captureRow], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-guide-1")) {
        return {
          rows: [["<html><body><h1>Guide Raw Source</h1></body></html>", null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  Object.defineProperty(global.window.navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text) => {
        copiedText = text;
      },
    },
  });
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: global.window.navigator,
  });

  await ui.click("Original source");
  const sourceDialog = document.querySelector('[role="dialog"]');
  assert.ok(sourceDialog);
  assert.match(sourceDialog.textContent, /Original source/);
  assert.match(sourceDialog.textContent, /<html><body><h1>Guide Raw Source<\/h1><\/body><\/html>/);

  await ui.click("Copy");
  assert.equal(copiedText, "<html><body><h1>Guide Raw Source</h1></body></html>");
  assert.match(sourceDialog.textContent, /Copied/);

  await ui.click("Capture details");
  const detailsDialog = document.querySelector('[role="dialog"]');
  assert.ok(detailsDialog);
  assert.match(detailsDialog.textContent, /Capture details/);
  assert.match(detailsDialog.textContent, /Request.*Response.*Provenance/);
  assert.match(detailsDialog.textContent, /https:\/\/acme\.example\/guide#top/);
  assert.match(detailsDialog.textContent, /text\/html; charset=utf-8/);
  assert.match(detailsDialog.textContent, /88 ms/);
  assert.match(detailsDialog.textContent, /1\.0 KiB/);
  assert.match(detailsDialog.textContent, /abcdef0123456789/);
  assert.match(detailsDialog.textContent, /cap-guide-1/);
  assert.match(detailsDialog.textContent, /peer-xyz-123/);
  assert.match(detailsDialog.textContent, /fleet-abc-456/);
});

test("Timeline error discards partial data and offers Try again", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/flaky",
    site: "acme.example",
    title: "Flaky",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 2,
    snippet: null,
  };

  let fail = true;
  const ui = await mountPageView(t, {
    hit,
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        if (fail) throw new Error("indexer unavailable");
        return {
          rows: [makeCaptureRow({ id: "cap-ok", previousHash: null })],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-ok")) {
        return { rows: [["<p>Recovered body</p>", null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /Could not load timeline/);
  assert.match(ui.text(), /indexer unavailable/);
  assert.doesNotMatch(ui.text(), /Recovered body/);

  fail = false;
  await ui.click("Try again");
  assert.match(ui.text(), /Recovered body/);
});

test("ContentView renders unparsed text cleanly and recovers after a document SQL error", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/robots.txt",
    site: "acme.example",
    title: null,
    format: "unparsed",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };

  let failDoc = true;
  const ui = await mountPageView(t, {
    hit,
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        return {
          rows: [
            makeCaptureRow({
              id: "cap-txt",
              mediaType: "text/plain",
              format: "unparsed",
              previousHash: null,
            }),
          ],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-txt")) {
        if (failDoc) throw new Error("document read timed out");
        return {
          rows: [["User-agent: *\nDisallow: /private", null]],
          coverage: "1/1 indexers answered",
          indexingUncertain: false,
        };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /Could not load document content/);
  assert.match(ui.text(), /document read timed out/);

  failDoc = false;
  await ui.click("Try again");
  assert.match(ui.text(), /Unparsed format \(text\/plain\) — showing kept text\./);
  assert.match(ui.text(), /User-agent: \*/);
});

test("Timeline Fetch now adds a pending loading entry, polls until a new capture arrives, and handles error and timeout", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/pricing",
    site: "acme.example",
    title: "Acme Pricing",
    format: "html",
    observedAt: "2026-12-20T10:00:00Z",
    captures: 1,
    snippet: null,
  };

  const initialRow = makeCaptureRow({
    id: "cap-1",
    observedAt: "2026-12-20T10:00:00Z",
    contentSha256: "sha-v1",
    previousHash: null,
  });
  const freshRow = makeCaptureRow({
    id: "cap-2",
    observedAt: "2026-12-20T11:00:00Z",
    contentSha256: "sha-v2",
    previousHash: "sha-v1",
  });

  let resolveCrawl = null;
  let crawlError = null;
  let timelineRows = [initialRow];
  let fetchRequested = false;
  let timelinePollsAfterFetch = 0;
  let deliverFreshOnPoll = 2;

  const ui = await mountPageView(t, {
    hit,
    fetchOptions: { pollDelaysMs: [1], timeoutMs: 25 },
    requestCrawl: async () => {
      if (crawlError) throw new Error(crawlError);
      fetchRequested = true;
      if (resolveCrawl === "defer") {
        return new Promise((resolve) => {
          resolveCrawl = resolve;
        });
      }
    },
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) {
        if (deliverFreshOnPoll > 0 && fetchRequested) {
          timelinePollsAfterFetch += 1;
          if (timelinePollsAfterFetch >= deliverFreshOnPoll) {
            timelineRows = [freshRow, initialRow];
          }
        }
        return { rows: timelineRows, coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-1")) {
        return { rows: [["<main><p>Old pricing</p></main>", null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      if (sql === sqlMod.documentContentSql(hit.site, "cap-2")) {
        return { rows: [["<main><p>Updated pricing</p></main>", null]], coverage: "1/1 indexers answered", indexingUncertain: false };
      }
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });

  assert.match(ui.text(), /Old pricing/);
  const aside = document.querySelector('aside[aria-label="Capture timeline"]');
  assert.ok(aside);

  resolveCrawl = "defer";
  await ui.click("Capture now");
  assert.equal(ui.button("Capture now").disabled, true);
  assert.ok(aside.querySelector('[data-timeline-pending="true"]'));
  assert.ok(aside.querySelector('[data-timeline-dot="loading"]'));
  assert.match(aside.textContent, /Capturing….*Requesting…/);
  assert.doesNotMatch(aside.textContent, /Fetch requested\./);

  await act(async () => {
    resolveCrawl();
    await new Promise((resolve) => setTimeout(resolve, 25));
  });

  assert.ok(aside.querySelector('[data-timeline-pending="true"]') === null);
  assert.equal(ui.button("Capture now").disabled, false);
  assert.doesNotMatch(aside.textContent, /Fetch requested\./);
  assert.match(aside.textContent, /Latest.*First/);
  assert.match(ui.text(), /Updated pricing/);

  deliverFreshOnPoll = 0;
  resolveCrawl = null;
  crawlError = "dispatcher unavailable";
  await ui.click("Capture now");
  assert.ok(aside.querySelector('[data-timeline-pending="true"]') === null);
  assert.match(aside.textContent, /dispatcher unavailable/);

  crawlError = null;
  await ui.click("Capture now");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 45));
  });
  assert.ok(aside.querySelector('[data-timeline-pending="true"]') === null);
  assert.match(aside.textContent, /Still waiting for a capture\./);
  assert.ok(ui.button("Refresh"));
});
