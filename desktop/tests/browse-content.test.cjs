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
    "selection",
    "surroundings",
    "twins",
    "panel",
    "use-highlight",
    "timeline",
    "content-view",
    "highlight-menu",
    "view-tray",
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

test("only controls and short links share a row, and only the author's own line breaks are kept", () => {
  const { readPage } = loader({})("@/features/browse/html-reader");
  const { window } = new JSDOM("");
  const page = window.document.createElement("div");
  const { nodes, lang, dir } = readPage(
    `<html lang="ar" dir="rtl"><body>
      <div id="buttons"><div><button>Bid</button></div><div><button>Save</button></div></div>
      <div id="prose"><p>Read <a href="/a">one</a></p><p>Then <a href="/b">two</a></p></div>
      <div id="sentence">Choose <a href="/a">one</a> or <a href="/b">two</a></div>
      <ul id="places"><li><a href="/a">Auburn</a></li><li><a href="/b">Dothan</a></li><li><a href="/c">Mobile</a></li></ul>
      <ul id="facts"><li>wheezing</li><li>coughing</li><li>breathlessness</li></ul>
      <ul id="stories"><li><a href="/a">${"A long headline ".repeat(3)}</a></li><li><a href="/b">${"Another headline ".repeat(3)}</a></li><li><a href="/c">C</a></li></ul>
      <p id="listing">Card: Mewtwo\nRarity: RRR\n\nKept in a sleeve.</p>
      <p id="wrapped">Be careful when parsing\ndata from untrusted\nsources.</p>
      <p id="words"><a href="/a">Skip to content</a><a href="/b">Skip to menu</a> <b>W</b><span>iki</span></p>
    </body></html>`,
    "https://acme.example/",
    window,
  );
  page.append(...nodes);
  const marked = (name) => [...page.querySelectorAll(`[${name}]`)].map((element) => element.id || element.textContent);
  assert.deepEqual([lang, dir], ["ar", "rtl"]);
  assert.deepEqual(marked("data-owc-row"), ["buttons", "places"]);
  assert.deepEqual(marked("data-owc-lines"), ["listing"]);
  assert.deepEqual(marked("data-owc-gap"), ["Skip to menu"]);
  window.close();
});

test("a page opens at its own title, not at the site's name or an article deep inside it", () => {
  const { openingPlace } = loader({})("@/features/browse/html-reader");
  const opens = (html, tops = {}) => {
    const { window } = new JSDOM(html);
    for (const element of window.document.querySelectorAll("[id]")) {
      element.getBoundingClientRect = () => ({ top: tops[element.id] ?? 0 });
    }
    return openingPlace(window.document.body)?.id ?? null;
  };
  assert.equal(opens('<header><h1 id="site">Acme</h1></header><main id="main"><header><h1 id="title">Paris</h1></header></main>'), "title");
  assert.equal(opens('<h1 id="title">Dune</h1><main id="main"><p>Text</p></main>'), "title");
  assert.equal(opens('<main id="main"><p>Files</p><h1 id="readme">Readme</h1></main>', { main: 1800, readme: 5200 }), "main");
  assert.equal(opens('<h1 id="empty"> </h1><p>Text</p>'), null);
});

test("each layout rule applies only where the page's own markup is clear", () => {
  const { readPage } = loader({})("@/features/browse/html-reader");
  const { window } = new JSDOM("");
  const read = (html) => {
    const page = window.document.createElement("div");
    page.append(...readPage(html, "https://acme.example/", window).nodes);
    return page;
  };
  const marked = (html, name) => [...read(html).querySelectorAll(`[data-owc-${name}]`)].map((element) => element.id);

  const steps = '<li><a href="/">Home</a></li><li><a href="/b">Books</a></li><li>Dune</li>';
  assert.deepEqual(marked(`<ul id="a" class="breadcrumb">${steps}</ul><nav aria-label="Breadcrumbs"><ol id="b">${steps}</ol></nav><ul id="c">${steps}</ul>`, "crumbs"), ["a", "b"]);

  const details = '<div id="details"><h1>Dune</h1><p>£9, in stock</p></div>';
  const beside = (picture, rest = details) => `<main><div id="pair">${picture}${rest}</div></main>`;
  assert.deepEqual(marked(beside('<div id="cover"><img alt="Dune"></div>'), "side"), ["cover", "details"]);
  for (const plain of [
    beside('<div><img alt="Logo" width="40" height="40"></div>'),
    beside('<div><img alt=""></div>'),
    beside("<div><img></div>"),
    beside(`<div><img alt="Map"><p>${"A long story. ".repeat(20)}</p></div>`),
    beside('<nav><img alt="Acme"></nav>'),
    beside('<div><img alt="Dune"></div>', "<h1>Dune</h1>"),
  ]) assert.deepEqual(marked(plain, "pair"), [], plain);

  assert.deepEqual(marked(beside('<div><img alt="Sale" width="1200" height="200"></div>'), "pair"), []);
  assert.deepEqual(marked(beside('<div><img alt="Dune" width="600" height="400"></div>'), "pair"), ["pair"]);

  const shapes = (n) => '<path d="M0 0h9" style="fill:none;stroke:rgb(0,0,0);background:url(//evil.example)"></path>'.repeat(n);
  const svg = (id, inside, box = "0 0 900 700") => `<svg id="${id}" viewBox="${box}">${inside}</svg>`;
  const diagrams = `${svg("railroad", `${shapes(3)}<rect fill="#ffffff"></rect><text>SELECT</text>`)}${svg("chart", shapes(20))}
    ${svg("logo", shapes(7))}${svg("icon", shapes(30), "0 0 24 24")}<a href="/">${svg("linked", `${shapes(30)}<text>Acme</text>`)}</a>`;
  assert.deepEqual(marked(diagrams, "diagram"), ["railroad", "chart"]);
  const railroad = read(diagrams).querySelector("#railroad");
  assert.equal(railroad.style.width, "900px");
  assert.equal(railroad.querySelectorAll("[data-owc-ground]").length, 1);
  assert.deepEqual([...railroad.querySelector("path").attributes].map(({ name, value }) => [name, value]), [["d", "M0 0h9"], ["fill", "none"], ["stroke", "currentColor"]]);

  const specs = `<ul id="specs">${"<li>Released in 2023</li>".repeat(9)}</ul>`;
  const below = (gap) => `<section><div><h1>Phone</h1>${gap}</div><div id="body"><div id="photo"><img alt="Phone"></div>${specs}</div></section>`;
  assert.deepEqual(marked(below("<p>Share</p>"), "side"), ["photo", "specs"]);
  assert.deepEqual(marked(below(`<p>${"An introduction. ".repeat(20)}</p>`), "side"), []);

  const named = (title, heading) => marked(`<title>${title}</title><h2 id="film">${heading}</h2><h2 id="cast">Cast</h2>`, "title");
  assert.deepEqual(named("The Third Man (1949) — Films", "The Third Man <i>(1949)</i>"), ["film"]);
  assert.deepEqual(named("Films", "The Third Man"), []);
  assert.deepEqual(marked("<title>Cast</title><h1>Film</h1><h2>Cast</h2>", "title"), []);

  const story = (n, media = `<img alt="" width="600" height="400"><img alt="" width="300" height="200">`) =>
    `<div id="s${n}"><div>${media}</div><div><h3><a href="/${n}">Story ${n}</a></h3><p>What happened.</p></div></div><hr>`;
  assert.deepEqual(marked([1, 2, 3].map((n) => story(n)).join(""), "teaser"), ["s1", "s2", "s3"]);
  assert.equal(read([1, 2, 3].map((n) => story(n)).join("")).querySelectorAll("[data-owc-repeat]").length, 3);
  assert.deepEqual(marked([1, 2].map((n) => story(n)).join(""), "teaser"), []);
  const forecast = ["Sat", "Sun", "Mon"].map((day) => `<div><b>${day}</b><img alt="light rain" width="90" height="90"><i>Temperature 7° and rain</i></div>`).join("");
  assert.deepEqual(marked([1, 2, 3].map((n) => story(n, `<div id="f${n}">${forecast}</div>`)).join(""), "teaser"), []);
  assert.deepEqual(marked(story(1, `<div id="days">${forecast}</div>`), "row"), ["days"]);
  assert.deepEqual(marked(`<div><div><b>One</b><i>a</i></div><div><i>b</i><b>Two</b></div><div><b>Three</b><i>c</i></div></div>`, "row"), []);

  const tile = (items) => `<li><a href="/">Computers<ul>${items.map((item) => `<li>${item}</li>`).join("")}</ul></a></li>`;
  const short = ["Laptops", "Tablets", "Parts"];
  assert.deepEqual(marked(`<ul id="grid">${tile(short).repeat(3)}</ul><ul id="rest">${tile(short)}</ul>`, "tiles"), ["grid", "rest"]);
  assert.deepEqual(marked(`<ul>${tile(short).repeat(2)}</ul><ul>${tile([...short, "A long point about computers"]).repeat(3)}</ul>`, "tiles"), []);

  const table = (rows) => `<table>${"<tr><td>1</td><td>2</td></tr>".repeat(rows)}</table>`;
  assert.deepEqual(marked(`<div id="joined">${table(5)}<div><div>${table(5)}</div></div></div>`, "joined"), ["joined"]);
  assert.deepEqual(marked(`<div>${table(5)}${table(6)}</div><div>${table(5)}<div>Away ${table(5)}</div></div><div>${table(5)}<p>x</p>${table(5)}</div>`, "joined"), []);

  const direction = (html) => readPage(html, "https://acme.example/", window).dir;
  assert.equal(direction('<html lang="he"><body><p>שלום לכולם</p><p>OK</p></body></html>'), "rtl");
  assert.equal(direction("<p>The Hebrew word שלום means peace</p>"), "");
  assert.equal(direction('<html dir="ltr"><body>שלום</body></html>'), "ltr");

  const list = (items) => `<ul id="list">${items.map((item) => `<li>${item}</li>`).join("")}</ul>`;
  const book = (name, image = `<img alt="${name} cover">`) => `<a href="/${name}">${image}${name}</a><p>£9</p>`;
  assert.deepEqual(marked(list([book("Dune"), book("Emma"), book("Ulysses")]), "cards"), ["list"]);
  for (const plain of [
    list([book("Dune"), book("Emma")]),
    list(["Dune", "Emma", "Ulysses"].map((name) => book(name, '<img alt="">'))),
    list(["Dune", "Emma", "Ulysses"].map((name) => book(name, '<img width="48" height="48">'))),
    list(["Dune", "Emma", "Ulysses"].map((name) => book(name, '<img alt="Avatar" width="32" height="32">'))),
    list([book("Dune"), book("Emma"), book("Ulysses"), book("Notes") + "word ".repeat(100)]),
    `<nav>${list([book("Dune"), book("Emma"), book("Ulysses")])}</nav>`,
  ]) assert.deepEqual(marked(plain, "cards"), [], plain);

  const drawn = (html) => [...read(html).querySelectorAll("[data-owc-stars]")].map((stars) => [stars.dataset.owcStars, stars.textContent, stars.title]);
  assert.deepEqual(drawn('<p class="star-rating Three"><i></i></p><span aria-label="4.7 out of 5"></span>'), [
    ["★★★☆☆", "", "Drawn by OWC from the page’s “star-rating Three”"],
    ["★★★★★", "", "Drawn by OWC from the page’s “4.7 out of 5”"],
  ]);
  assert.deepEqual(drawn('<p class="star-rating"><i></i></p><p class="column three"></p><p class="rating four">Four</p><i aria-label="yachts out of 50"></i>'), []);

  const links = Array.from({ length: 6 }, (_, i) => `<li><a href="/${i}">Language ${i}</a></li>`).join("");
  const opener = (menu) => `<button aria-expanded="false" aria-controls="menu">Open</button><div id="menu">${menu}</div>`;
  assert.deepEqual(marked(opener(`<ul>${links}</ul>`), "menu"), ["menu"]);
  assert.deepEqual(marked(`<input type="checkbox" aria-haspopup="true"><label>Tools</label><div id="tools"><ul>${links}</ul></div>`, "menu"), ["tools"]);
  assert.deepEqual(marked(opener(`<p>${"An answer to a question. ".repeat(20)}</p><ul>${links}</ul>`), "menu"), []);
  assert.deepEqual(marked(`<ul>${links}</ul>`, "menu"), []);

  const captions = [...read('<figure><img alt="A crater in Kyiv"><figcaption>A crater in Kyiv</figcaption></figure><img alt="A map">').querySelectorAll("img")];
  assert.deepEqual(captions.map((image) => [image.textContent, image.firstChild.title]), [["", "A crater in Kyiv"], ["A map", "A map"]]);
  window.close();
});

test("text the page hides stays hidden until asked for, and embedded text is only counted", async (t) => {
  const sqlMod = loader({})("@/features/browse/sql");
  const hit = {
    url: "https://acme.example/", site: "acme.example", title: "Acme", format: "html",
    observedAt: "2026-12-20T10:00:00Z", captures: 1, snippet: null,
  };
  const html = `<h1>Acme</h1><p hidden>Cookies accepted <i style="display: none">twice</i></p>
    <div style="color: red; Display:NONE">Old price</div><p style="--display: none; visibility: visible">Shown</p>
    <dialog>Sign in</dialog><dialog open>Open</dialog><div hidden></div>
    <x-card><template shadowrootmode="open"><style>p { color: red }</style><x-in><template shadowrootmode="open">Inner</template></x-in></template></x-card>
    <x-card><template shadowrootmode="open"><style>p { color: red }</style></template></x-card><template>Unused</template>`;
  const ui = await mountPageView(t, {
    hit,
    sqlHandler: async (sql) => {
      if (sql === sqlMod.timelineSql(hit.site, hit.url, 0)) return { rows: [makeCaptureRow({ previousHash: null })], coverage: null, indexingUncertain: false };
      if (sql === sqlMod.documentContentSql(hit.site, "cap-1")) return { rows: [[html, null]], coverage: null, indexingUncertain: false };
      throw new Error(`Unexpected SQL: ${sql}`);
    },
  });
  const reader = document.querySelector(".owc-reader");
  const ways = () => [...reader.querySelectorAll("[data-owc-hidden]")].map((element) => element.dataset.owcHidden);
  assert.match(ui.text(), /The page marks 3 pieces of text as hidden\./);
  assert.match(ui.text(), /1 component with more text can only be read in Rows\./);
  assert.doesNotMatch(reader.textContent, /Inner|Unused/);
  assert.deepEqual(ways(), ["hidden", "style", "style", "dialog", "hidden"]);
  assert.equal(reader.hasAttribute("data-owc-revealed"), false);

  const { readHighlight } = loader({ "./html-reader": loader({})("@/features/browse/html-reader") })("@/features/browse/selection");
  const highlighted = () => {
    document.getSelection().selectAllChildren(reader);
    return readHighlight(document.body, document.getSelection()).selections[0].selectedText;
  };
  assert.equal(highlighted(), "Acme Shown Open");
  await ui.click("Show");
  assert.equal(reader.hasAttribute("data-owc-revealed"), true);
  assert.equal(highlighted(), "Acme Cookies accepted twice Old price Shown Sign in Open");
  await ui.click("Hide");
  assert.equal(highlighted(), "Acme Shown Open");
});

test("text that looks like a tag is shown, and a hostile page still gets nothing past the reader", () => {
  const { readPage } = loader({})("@/features/browse/html-reader");
  const { window } = new JSDOM("");
  const read = (html) => {
    const page = window.document.createElement("div");
    page.append(...readPage(html, "https://acme.example/", window).nodes);
    return page;
  };
  const code = "&lt;Profiler&gt; and &lt;script&gt;alert(1)&lt;/script&gt;";
  const shown = read(`<ul><li><a href="/p">${code}<!-- --></a></li><li><code>${code}</code></li></ul>`);
  assert.deepEqual([...shown.querySelectorAll("li")].map((item) => item.textContent), Array(2).fill("<Profiler> and <script>alert(1)</script>"));
  assert.equal(shown.querySelector("script, profiler"), null);

  const run = "<img src=x onerror=alert(1)>";
  const hostile = [
    `<math><mtext><table><mglyph><style><!--</style><img title="--&gt;${run}">`,
    `<svg></p><style><a id="</style>${run}">`,
    `<svg><desc><noscript>&lt;/noscript&gt;${run}</noscript></desc><foreignObject><iframe srcdoc="${run}"></iframe></foreignObject></svg>`,
    `<form><math><mtext></form><form><mglyph><style></math>${run}`,
    `<noscript><p title="</noscript>${run}"></noscript>`,
    `<a title="</title>${run}" href="jav&#x09;ascript:alert(1)">a</a><a xlink:href="javascript:alert(1)">b</a>`,
    `<svg><a xlink:href="javascript:alert(1)"><text>c</text></a><animate attributeName="href" to="javascript:alert(1)"></animate><set attributeName="onload" to="alert(1)"></set></svg>`,
    `<template><script>alert(1)</script></template><x-a onclick="alert(1)" is="x-b">d</x-a><xmp><script>alert(1)</script></xmp>`,
    `<div patchsrc="https://evil.example/p" for="x">f</div><template for="x" patchsrc="https://evil.example/q">g</template>`,
    `<!--><script>alert(1)</script>--><!--[if IE]>${run}<![endif]--><body onload="alert(1)"><details open ontoggle="alert(1)">e</details>`,
  ];
  for (const html of hostile) {
    const page = read(html);
    assert.equal(page.querySelector("script, style, iframe, foreignObject, noscript, template, animate, set, object, embed"), null, html);
    for (const element of page.querySelectorAll("*")) {
      assert.ok(!(element instanceof window.HTMLImageElement), html);
      for (const { name, value } of element.attributes) {
        assert.ok(!/^on|^src|^srcdoc$|^is$|^patchsrc$/i.test(name), `${name} in ${html}`);
        if (/href$/i.test(name)) assert.match(value, /^https?:/, html);
      }
    }
  }
  window.close();
});

test("the reader shows the whole page with nothing that can run, send or load", () => {
  const { readPage } = loader({})("@/features/browse/html-reader");
  const { window } = new JSDOM("");
  const page = window.document.createElement("div");
  page.append(
    ...readPage(
      `<!doctype html><html><head><title>Ignored</title><base href="https://evil.example/"><style>body { display: none; }</style></head>
      <body bgcolor="#ffffff">
        <header><a href="/">Site Home</a></header>
        <nav><a href="/docs">Docs</a></nav>
        <aside><p>Sidebar note</p></aside>
        <ul>${Array.from({ length: 35 }, (_, i) => `<li><a href="/cat/${i}">Category ${i}</a></li>`).join("")}</ul>
        <table bgcolor="#f6f6ef"><tr><td><font color="#000000" style="color:red" onclick="alert(1)">Comment</font></td></tr></table>
        <p>Read <a href="about" ping="https://evil.example">About</a>, <a href="javascript:alert(1)">Bad JS</a>, <a href="data:text/html,hi">Bad Data</a></p>
        <img src="https://evil.example/hero.jpg" srcset="https://evil.example/2x.jpg 2x" alt="Mountain view" width="600" height="300" onerror="alert(1)">
        <img src="https://evil.example/indent.gif" width="40" height="1">
        <script>window.pwned = true;</script><iframe src="https://evil.example/frame"></iframe>
        <svg viewBox="0 0 9 9"><path d="M0 0" fill="#000"></path><path d="M1 1" fill="#ff333f"></path><path d="M2 2" fill="none"></path>
          <image href="https://evil.example/i.png"></image><use href="https://evil.example/u.svg#a"></use><script>alert(2)</script></svg>
        <video src="https://evil.example/v.mp4"></video><object data="https://evil.example/a.swf"></object><embed src="https://evil.example/b.swf">
        <form action="https://evil.example/submit"><input name="q" placeholder="Find a book"><input type="password" value="hunter2">
          <input type="submit" value="Go"><button formaction="https://evil.example">Buy now</button><button aria-label="Share"><i></i></button>
          <select><option>Paperback</option><option selected>Hardback</option></select><textarea>Dear shop</textarea></form>
        <footer><p>Copyright Acme</p></footer>
      </body></html>`,
      "https://acme.example/docs/intro",
      window,
    ).nodes,
  );

  assert.equal(page.querySelectorAll("script, style, iframe, object, embed, link, meta, base, video, image, use").length, 0);
  assert.doesNotMatch(page.outerHTML, /evil\.example|onclick|onerror|srcset|ping=|javascript:|bgcolor|color=/i);
  assert.ok(!page.textContent.includes("hunter2"));
  const live = ["HTMLFormElement", "HTMLButtonElement", "HTMLInputElement", "HTMLSelectElement", "HTMLTextAreaElement", "HTMLImageElement"];
  for (const element of page.querySelectorAll("*")) for (const name of live) assert.ok(!(element instanceof window[name]), name);

  for (const words of ["Site Home", "Docs", "Sidebar note", "Category 34", "Comment", "Buy now", "Paperback", "Dear shop", "Copyright Acme"]) {
    assert.ok(page.textContent.includes(words), words);
  }
  assert.equal(page.querySelector("details, summary"), null);
  assert.deepEqual(
    [...page.querySelectorAll("form owc-stand-in")].map((added) => added.textContent),
    ["Find a book", "", "Go", "Share"],
  );
  assert.equal(page.querySelector("[data-owc-chosen]").textContent, "Hardback");

  const [hero, indent] = page.querySelectorAll("img > owc-stand-in");
  assert.deepEqual([hero.textContent, hero.style.width, hero.style.aspectRatio], ["Mountain view", "480px", "600 / 300"]);
  assert.deepEqual([indent.dataset.owcImage, indent.style.width], ["spacer", "40px"]);
  assert.deepEqual([...page.querySelectorAll("path")].map((path) => path.getAttribute("fill")), ["currentColor", "#ff333f", "none"]);

  const links = Object.fromEntries([...page.querySelectorAll("p a")].map((a) => [a.textContent, [a.getAttribute("href"), a.dataset.owcUrl]]));
  assert.deepEqual(links, {
    About: ["https://acme.example/docs/about", "https://acme.example/docs/about"],
    "Bad JS": [null, undefined],
    "Bad Data": [null, undefined],
  });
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
    ["1", '"x', 'y"', "3"],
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

  await act(async () => {
    resolveCrawl();
    await new Promise((resolve) => setTimeout(resolve, 25));
  });

  assert.ok(aside.querySelector('[data-timeline-pending="true"]') === null);
  assert.equal(ui.button("Capture now").disabled, false);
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
