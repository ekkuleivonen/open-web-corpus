const assert = require("node:assert/strict");
const { DatabaseSync } = require("node:sqlite");
const { test } = require("node:test");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");

const loader = require("./loader.cjs");
const load = (name, imports = {}) => loader(imports)(`@/features/crawls/${name}`);

const history = load("history");
const { initialHistory, historyPage, changeHistory, summary, validKey, timestamp, duration, pageSize } = history;
const captures = load("captures");
const { activity, activitySql, capturesSql, median, shortUrl } = captures;
const fleetCrawl = {
  site: "example.org", name: "news", pattern: "https://example.org/*", from: "https://example.org/start",
  began: "1798000000123456789", limit: 10, starter: "vps", fleet_id: "mine",
};
const progress = {
  state: "Finished", partial: false, captures: 12, ready_captures: 9, awaiting_indexing: 3, places: 10, redirects: 2, flagged: 1, moved: null, lost: false,
  ended: "1798000060123456789", updated: "1798000060123456789", archive_answered: 2, archivers: 2,
  archive_copies: 1, archive_fleets: 1, indexers: 1, index_answered: 1, crawl_copies: 2, end_note_copies: 1,
  dispatchers: 2, dispatch_answered: 2, holders: [{ peer_id: "vps", job: "Both", ready: 9, archived: 12 }],
};
const crawl = summary(fleetCrawl, progress);
const filters = { flagged: false, url: "" };

function rows(db, sql) {
  const statement = db.prepare(sql);
  statement.setReturnArrays(true);
  return statement.all();
}

function database(t) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.function("regexp_like", (text, pattern) => Number(new RegExp(pattern).test(text)));
  db.function("ends_with", (text, end) => Number(text.endsWith(end)));
  db.exec("CREATE TABLE captures(site, capture_id, url, host, path, query, observed_at, http_status, flags, flagged, peer, fleet_id)");
  const insert = db.prepare("INSERT INTO captures VALUES(?,?,?,?,?,?,?,?,?,?,?,?)");
  function add(id, url, ns, status = 200, peer = "alice", flagged = 0, site = fleetCrawl.site) {
    const u = new URL(url);
    insert.run(site, id, url, u.hostname, u.pathname, u.search ? u.search.slice(1) : null, ns, status,
      flagged ? '["blocked"]' : '[]', flagged, peer, peer === "vps" ? "my" : "other");
  }
  return { db, add };
}

test("sorting and selecting across pages keep one-nanosecond differences and break ties by key", () => {
  const records = Array.from({ length: 88 }, (_, i) => summary({
    ...fleetCrawl, name: `n${i}`, starter: i % 2 ? "vps" : "here", began: String(BigInt(fleetCrawl.began) + BigInt(i % 5)),
    pattern: i % 2 ? "https://example.org/a'b%_" : fleetCrawl.pattern,
  }, { ...progress, state: i % 4 ? "Finished" : "StillCollecting", ended: i % 4 ? progress.ended : null,
    captures: i % 9 + 10, ready_captures: i % 9, updated: String(BigInt(progress.updated) + BigInt(i % 7)) }));
  const ids = (list) => list.map((r) => r.id);
  const now = 1798000123000;
  const page = (options, selected = null) => historyPage(records, { ...initialHistory, ...options }, "here", selected, now);
  const all = (options) => [1, 2, 3, 4].flatMap((n) => page({ ...options, page: n }).rows);
  const compare = (a, b) => Number(a > b) - Number(a < b);
  const activeFirst = (a, b) => compare(!!a.ended, !!b.ended) || compare(b.began, a.began) || compare(a.id, b.id);
  assert.deepEqual(ids(all({})), ids(records.toSorted(activeFirst)));
  const selected = page({}, records.toSorted(activeFirst)[pageSize * 3].id);
  assert.equal(selected.page, 4);
  assert.equal(selected.rows[0], selected.crawl);
  const sortValue = {
    pattern: (r) => r.pattern, status: (r) => r.status, saved: (r) => r.saved, indexed: (r) => r.indexed,
    started: (r) => r.began, updated: (r) => r.updated,
    duration: (r) => (r.ended ? BigInt(r.ended) : BigInt(now) * 1000000n) - BigInt(r.began),
  };
  for (const [key, by] of Object.entries(sortValue)) {
    for (const descending of [true, false]) {
      const sorted = records.toSorted((a, b) => (descending ? -1 : 1) * compare(by(a), by(b)) || compare(a.id, b.id));
      const options = changeHistory({ ...initialHistory, page: 3 }, { sort: { key, descending } });
      assert.equal(options.page, 1);
      assert.deepEqual(ids(all(options)), ids(sorted));
    }
  }
  assert.deepEqual(ids(page({ mine: true, status: "Finished", pattern: "ORG/N2" }).rows),
    ids(records.filter((r) => r.name.startsWith("n2") && r.ended && r.starter === "here").sort(activeFirst)));
  assert.equal(page({ pattern: "A'b%_" }).pages, 2);
  assert.equal(page({ pattern: "' OR true --" }).rows.length, 0);
  assert.equal(timestamp(fleetCrawl.began), "2026-12-23T04:26:40.123456789Z");
  assert.equal(timestamp("-1"), "1969-12-31T23:59:59.999999999Z");
  assert.equal(duration(crawl, now), "1m 0s");
  assert.equal(duration({ ...crawl, ended: String(BigInt(crawl.ended) - 1n) }, now), "59s");
  assert.equal(duration(summary(fleetCrawl, null), now), "—");
});

test("preview and activity match only the starting site, whole host labels and literal URL parts within inclusive nanosecond bounds", (t) => {
  const { db, add } = database(t);
  const start = BigInt(crawl.began);
  const end = BigInt(crawl.ended);
  const path = "/a'b.%25_+($)[x]/here/there?q=1&end=yes";
  const url = `http://example.org:44${path}`;
  add(1, url, start - 1n);
  add(2, url, start);
  add(3, `https://one.two.example.org${path}`, end);
  add(4, url, end + 1n);
  add(5, `https://notexample.org${path}`, start);
  add(6, `https://example.org.example.net${path}`, start);
  add(7, url + "x", start);
  add(8, url.replace(".%25_", "x%25_"), start);
  add(9, url, start, 200, "alice", 0, "other.test");
  add(10, `ftp://example.org${path}`, start);
  const wildcard = { ...crawl, pattern: "https://*.example.org:8080/a'b.%25_+($)[x]/*?q=*&end=yes" };
  const matched = (item) => {
    const statement = db.prepare(capturesSql(item, filters));
    statement.setReadBigInts(true);
    const result = statement.all();
    assert.equal(activity(rows(db, activitySql(item))).total, result.length);
    return result.map((r) => Number(r.capture_id));
  };
  assert.deepEqual(matched(wildcard), [3, 2]);
  assert.deepEqual(matched({ ...wildcard, ended: null }), [4, 3, 2]);
  assert.deepEqual(matched({ ...crawl, pattern: `https://example.org${path}` }), [2]);
  assert.deepEqual(matched({ ...crawl, site: "' OR true --" }), []);
  assert.deepEqual(matched({ ...crawl, pattern: "https://example.org/' OR true --" }), []);
  for (const key of ["began", "pattern"]) {
    assert.equal(capturesSql({ ...crawl, [key]: null }, filters), null);
    assert.equal(activitySql({ ...crawl, [key]: null }), null);
  }
});

test("captures per peer, gaps and the failed filter agree between the activity, preview, editor and export SQL", (t) => {
  const { db, add } = database(t);
  const item = { ...crawl, began: "1000000", ended: "4000000" };
  const url = "https://example.org/";
  add(1, url, 1000000, 302);
  add(2, url, 1000000, null, "vps", 1);
  add(3, `${url}100%_a`, 4000000, 200, "vps", 1);
  add(4, url, 5000000, 200, "alice", 1);
  for (let i = 0; i < 1100; i++) add(10 + i, url, 4000000);
  const groups = rows(db, activitySql(item));
  const data = activity(groups);
  assert.deepEqual(data.peers.toSorted((a, b) => a - b), [2, 1101]);
  assert.deepEqual([data.total, data.buckets[0], data.buckets[1], data.buckets.at(-1)], [1103, 2, 0, 1101]);
  for (const [chosen, matches] of [[filters, 1103], [{ flagged: true, url: "" }, 2], [{ flagged: true, url: " 0%_A " }, 1]]) {
    const [preview, editor, all] = ["preview", "editor", "all"].map((wanted) => rows(db, capturesSql(item, chosen, wanted)));
    assert.equal(all.length, matches);
    assert.deepEqual(editor, all.slice(0, 1000));
    assert.deepEqual(preview, all.slice(0, 15).map((row) => row.slice(0, 4)));
  }
  assert.throws(() => activity(Array(8193).fill(groups[0])), /Too many/);
});

test("the median is the middle peer, or halfway between the middle two", () => {
  assert.equal(median([215, 128]), 172);
  assert.equal(median([1000, 9, 10]), 10);
});

test("a listed address leaves out the host only when the pattern has a single host", () => {
  assert.equal(shortUrl("https://example.org/a/b?q=1", "example.org/*"), "/a/b?q=1");
  assert.equal(shortUrl("https://blog.example.org/a", "*.example.org/*"), "blog.example.org/a");
});

test("summary refreshes reuse historical activity and switching crawl or network discards late capture replies", async () => {
  const { QueryClient, QueryObserver } = require("@tanstack/react-query");
  const calls = [];
  const control = { sql: (sql, signal, scope) => new Promise((resolve) => calls.push({ sql, signal, scope, resolve })) };
  const { activityQuery } = load("queries", {
    "@/lib/control": { control },
    "@/features/peer/queries": {},
    "./history": history,
    "./captures": load("captures"),
  });
  const client = new QueryClient();
  const scope = { generation: 1, networkId: "first" };
  const first = activityQuery(scope, crawl);
  const observer = new QueryObserver(client, first);
  const stop = observer.subscribe(() => {});
  try {
    const answer = { rows: [] };
    calls[0].resolve(answer);
    await client.fetchQuery(first);
    observer.setOptions(activityQuery(scope, { ...crawl }));
    assert.equal(observer.getCurrentResult().isStale, false);
    assert.equal(calls.length, 1);
    const changed = activityQuery(scope, { ...crawl, indexed: 2 });
    const state = client.getQueryState(first.queryKey);
    assert.equal(first.refetchInterval({ state }), false);
    assert.equal(changed.refetchInterval({ state }), 15000);
    assert.equal(changed.refetchInterval({ state: { ...state, status: "error" } }), false);
    const pending = observer.refetch();
    const other = { ...crawl, id: "2p1" };
    observer.setOptions(activityQuery(scope, other));
    assert.equal(calls[1].signal.aborted, true);
    assert.equal(observer.getCurrentResult().data, undefined);
    const network = { ...scope, networkId: "second" };
    const next = activityQuery(network, other);
    observer.setOptions(next);
    assert.equal(calls[2].signal.aborted, true);
    assert.deepEqual(calls[3].scope, network);
    calls[3].resolve({ rows: [[1000, 1000, 0, "vps", 7]] });
    calls[1].resolve(answer);
    calls[2].resolve(answer);
    await Promise.all([pending, client.fetchQuery(next)]);
    assert.equal(observer.getCurrentResult().data.value.total, 7);
  } finally {
    stop();
    client.clear();
  }
});

const timeDisplay = loader({})("@/components/timestamp");
const display = load("display", { "@/lib/native": {} });

test("local crawl times keep exact capture precision and distinguish intervals across midnight", () => {
  const at = new Date(2026, 11, 15, 14, 34, 12, 123);
  const value = at.toISOString().replace(".123Z", ".123456789Z");
  const time = (props) => renderToStaticMarkup(createElement(timeDisplay.Timestamp, { value, ...props }));
  assert.match(time(), />15 Dec 2026, 14:34:12<\/time>/);
  assert.match(time({ short: true }), /title="15 Dec 2026, 14:34:12.123456789 /);
  assert.match(time({ short: true }), />15 Dec, 14:34<\/time>/);
  assert.match(time({ exact: true, short: true }), /title="[^"]+\.123456789 [^"]+"[^>]*>14:34:12<\/time>/);
  assert.match(time({ exact: true }), />15 Dec 2026, 14:34:12\.123456789\s[^<]+<\/time>/);
  assert.match(time({ now: at.getTime() + 1000 }), />just now</);
  assert.match(timeDisplay.intervalLabel(at.getTime(), 1).text, /14:34:12\.123.*14:34:12\.124/);
  const midnight = new Date(2026, 11, 16).getTime();
  assert.match(timeDisplay.intervalLabel(midnight - 1000, 2000).text, /15 Dec 2026.*23:59:59.*16 Dec 2026.*00:00:01/);
});

test("the captures graph shows gaps, pulses only while the crawl collects and needs more than one interval", () => {
  const { CapturesGraph } = load("activity", { "./captures": captures });
  const graph = (rows, live) => renderToStaticMarkup(createElement(CapturesGraph, { data: rows && activity(rows), live }));
  const rows = [[1000, 1002, 0, "vps", 10], [1000, 1002, 2, "vps", 1], [1000, 1002, 2, "alice", 2]];
  const still = graph(rows, false);
  assert.deepEqual(still.match(/data-lit="\d+"/g), ['data-lit="5"', 'data-lit="0"', 'data-lit="2"']);
  assert.doesNotMatch(still, /owc-matrix-cell/);
  assert.equal(graph(rows, true).match(/owc-matrix-cell/g).length, 1);
  assert.equal(graph([[1000, 1000, 0, "vps", 1]], false), "");
  assert.doesNotMatch(graph(undefined, true), /<title>|owc-matrix-cell/);
});

const layout = {
  Screen: ({ actions, inspector, children }) => createElement("section", null, actions, children, inspector),
  EmptyState: "p", Inspector: ({ children }) => createElement("aside", null, children), InspectorButton: () => null,
  InspectorSection: "section", PropertyList: ({ rows }) => rows.map(([name, value]) => createElement("div", { key: name }, name, value)),
};
const detailImports = {
  "@/components/layout/screen": layout,
  "@/app/session": { useOpenQuery: () => () => {} }, "@/lib/native": {}, "@/lib/control": { control: {} },
  "./history": history, "./display": display, "./captures": captures,
  "./activity": load("activity", { "./captures": captures }),
  "./capture-list": load("capture-list", { "@/components/layout/screen": layout, "./captures": captures }),
};
const peer = { peerId: "here", fleetId: "mine", fleetIds: { here: "mine", vps: "mine" }, networkId: "test" };

function panel(status, { groups = {}, listed = {}, connected = peer, from = fleetCrawl } = {}) {
  const { CrawlDetails } = load("details", {
    ...detailImports,
    "@tanstack/react-query": { useQuery: (query) => query, useMutation: () => ({}) },
    "./queries": { activityQuery: () => groups, previewQuery: () => listed },
  });
  return renderToStaticMarkup(createElement(CrawlDetails, { crawl: summary(from, status), peer: connected, now: 1798000123000 }));
}
const read = (rows) => ({ data: { value: rows } });
const byPeer = (...counts) => read(activity(counts.map((n, i) => [1000, 1040, 0, `p${i}`, n])));
const figures = (html) => [...html.matchAll(/font-semibold text-foreground">([^<]+)</g)].map((m) => m[1]);

test("the figures are the crawl's captures, its peers and, with several peers, the median", () => {
  assert.deepEqual(figures(panel({ ...progress, captures: 343 }, { groups: byPeer(215, 128) })), ["343", "2", "172"]);
  assert.deepEqual(figures(panel(progress, { groups: byPeer(12) })), ["12", "1"]);
  assert.deepEqual(figures(panel(progress)), ["12", "—"]);
  const none = { ...progress, partial: true, archive_answered: 0, captures: 0, ready_captures: 0, flagged: 0 };
  for (const state of ["StillCollecting", "LimitReached", "Finished"]) {
    const html = panel({ ...none, state });
    assert.ok(html.includes(history.statuses[state] + " · Partial"));
    assert.deepEqual(figures(html), ["—", "—"]);
  }
});

test("failures, the limit, missing captures and holder coverage appear only when they matter", () => {
  const healthy = { ...progress, awaiting_indexing: 0, flagged: 0, limit: 1000, end_note_copies: 2, archive_copies: 2 };
  const shows = (change, options) => {
    const html = panel({ ...healthy, ...change }, options);
    return [/ failed</, /page limit/, /not searchable/, /Holder coverage/, /Crawl again/].map((part) => Number(part.test(html))).join("");
  };
  const live = { state: "StillCollecting", ended: null };
  assert.equal(shows({}), "00001");
  assert.equal(shows(live), "00000");
  assert.equal(shows({ ...live, flagged: 2, places: 900 }), "11000");
  assert.equal(shows({ ...live, places: 899 }), "00000");
  assert.equal(shows({ ...live, awaiting_indexing: 5, crawl_copies: 1, partial: true }), "00000");
  assert.equal(shows({ awaiting_indexing: 5 }), "00101");
  for (const change of [{ crawl_copies: 1 }, { end_note_copies: 1 }, { archive_copies: 1 }, { partial: true }]) {
    assert.equal(shows(change), "00011");
    assert.equal(shows(change, { connected: { ...peer, solo: true } }), "00001");
  }
  assert.match(panel({ ...progress, moved: "https://new.example/" }), /has moved to https:\/\/new\.example\/, outside the pattern/);
  assert.match(panel({ ...progress, lost: true }), /do not lead to a page/);
});

test("a failed read offers another try unless the running crawl will read again by itself", () => {
  const failed = { isError: true, error: "offline" };
  const live = { ...progress, state: "StillCollecting", ended: null };
  const known = { ...failed, ...byPeer(12) };
  assert.match(panel(progress, { groups: known }), /offline.*Try again/);
  assert.match(panel(live, { groups: failed }), /offline.*Try again/);
  assert.match(panel(live, { groups: byPeer(12), listed: failed }), /Try again/);
  assert.doesNotMatch(panel(live, { groups: known, listed: read([]) }), /Try again/);
});

test("a crawl with no readable status keeps what the crawl list knows", () => {
  const unknown = { ...progress, partial: true, archive_answered: 0, state: "Unknown", pattern: null, began: null };
  assert.match(panel(unknown), /example.org\/\*.*Progress unknown/);
  assert.match(panel(null), /example.org\/\*.*Progress unavailable/);
  assert.equal(summary(fleetCrawl, unknown).began, fleetCrawl.began);
  assert.equal(summary(fleetCrawl, null).from, fleetCrawl.from);
  assert.equal(summary(fleetCrawl, unknown).limit, fleetCrawl.limit);
  assert.equal(summary(fleetCrawl, undefined).status, "Pending");
});

test("a slow lookup does not hide fleet rows; keyboard selection, the failed filter, export, repeat and an unknown watch use the right crawl", async (t) => {
  const { JSDOM } = require("jsdom");
  const { act } = require("react");
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  window.HTMLElement.prototype.scrollIntoView = () => {};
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
  const watched = { ...fleetCrawl, name: "other", pattern: null, began: null, starter: null };
  const list = [fleetCrawl, { ...fleetCrawl, name: "slow" }, { ...fleetCrawl, name: "offline" }];
  const calls = [];
  let repeat, draft, saved;
  const control = {
    listCrawls: async () => [...list],
    crawlStatus: async (_, key) => {
      if (key.endsWith("slow")) return new Promise(() => {});
      if (key.endsWith("offline")) throw new Error("offline");
      return progress;
    },
    watchCrawl: async (scope, key) => {
      calls.push([scope, key]);
      list.push(watched);
      return { ...progress, ...watched, state: "Unknown", partial: true, holders: [] };
    },
    sql: async (sql) => { calls.push(sql); return { rows: sql.startsWith("WITH") ? [] : [["2026-12-23T04:26:41Z", "https://example.org/a", 404, '["http_error"]', "vps", "mine", "c1"]] }; },
  };
  const { createStore } = loader({})("@/lib/store");
  const session = { watchedCrawl: createStore(null), openNewCrawl: (scope, initial) => { repeat = { scope, initial }; }, useOpenQuery: (origin, scope) => (sql) => { draft = { origin, scope, sql }; } };
  const queries = load("queries", { "@/lib/control": { control }, "@/features/peer/queries": {}, "./history": history, "./captures": captures });
  const details = load("details", {
    ...detailImports, "@/lib/control": { control }, "@/app/session": session, "./queries": queries,
    "@/lib/native": { exportCsv: async (name, contents) => { saved = { name, contents }; } },
  });
  const { CrawlView, CrawlsScreen } = load("crawls-screen", {
    "@/components/layout/screen": layout, "@/app/session": session, "@/lib/native": { shortcut: () => "" },
    "@/features/peer/fleet": { useKnownPeers: () => () => undefined },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: { generation: 3, peer } }) },
    "./layout/resizable": { ResizeHandle: () => null }, "./column-widths": { useColumnWidths: () => ({ widths: {} }) },
    "./queries": queries, "./details": details, "./display": display, "./history": history,
  });
  const { WatchCrawl } = load("watch-crawl", { "./queries": queries, "./history": history });
  const click = (text) => act(async () => [...document.querySelectorAll("button")].find((el) => el.textContent === text).click());
  await act(async () => root.render(createElement(QueryClientProvider, { client }, createElement(CrawlView, null, createElement(CrawlsScreen)),
    createElement(WatchCrawl, { scope: { generation: 3, networkId: "test" }, back() {}, watched: session.watchedCrawl.set }))));
  const grid = document.querySelector('[role="grid"]');
  assert.match(grid.textContent, /newsFinished.*offlineProgress unavailable.*slowChecking/);
  await act(async () => grid.parentNode.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  assert.equal(calls.length, 2);
  await click("1 failed");
  const failed = { flagged: true, url: "" };
  assert.deepEqual(calls.slice(2), [capturesSql(crawl, failed, "preview")]);
  await click("Open in SQL");
  assert.deepEqual(draft, { origin: "/crawls", scope: { generation: 3, networkId: "test" }, sql: capturesSql(crawl, failed) });
  await click("Export");
  assert.equal(calls[3], capturesSql(crawl, failed, "all"));
  assert.equal(saved.name, "owc-crawl-example.org-news.csv");
  assert.match(saved.contents, /https:\/\/example\.org\/a.*c1/);
  await click("Crawl again");
  assert.deepEqual(repeat, { scope: { generation: 3, networkId: "test" }, initial: { pattern: fleetCrawl.pattern, from: fleetCrawl.from, limit: 10 } });
  await click("Started here");
  const input = document.querySelector("form input");
  const type = (value) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await type("example.org/a/b");
  await click("Watch crawl");
  assert.match(document.querySelector("form").textContent, /Enter a crawl key like/);
  assert.equal(validKey("example.org/" + "ä".repeat(129)), false);
  await type("example.org/other");
  await click("Watch crawl");
  assert.deepEqual(calls.slice(4), [[{ generation: 3, networkId: "test" }, "example.org/other"]]);
  assert.match(document.querySelector('[aria-selected="true"]').textContent, /example.org\/other/);
  assert.match(document.querySelector("aside").textContent, /Progress unknown.*pattern and start time/);
});

test("the desktop peer runs preview, editor and activity SQL and excludes adjacent nanoseconds", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const owc = require("./peer.cjs")(t);
  const address = "https://127.0.0.1/a'b.%25_+($)[x]/here?q=1";
  owc("crawl", address, "--limit", "1");
  const { peerId } = JSON.parse(owc("status", "--json")).peer;
  const deadline = Date.now() + 15000;
  let record;
  do {
    [record] = JSON.parse(owc("crawl", "list", "--json"), (key, value, ctx) =>
      value !== null && ["began", "updated", "ended"].includes(key) ? ctx.source : value);
  } while (!record.status?.ready_captures && Date.now() < deadline);
  assert.equal(record.status?.ready_captures, 1);
  const item = summary(record, record.status);
  assert.equal(item.starter, peerId);
  const group = owc("sql", activitySql(item)).split("\n")[1].trim().split(/\s+/);
  assert.deepEqual(group.slice(2, 5), ["0", peerId, "1"]);
  for (const wanted of ["preview", "editor", "all"]) {
    const sql = capturesSql(item, { flagged: true, url: "" }, wanted);
    const answer = owc("sql", sql);
    assert.ok(answer.includes(address));
    assert.match(answer, /NULL\s+\["refused"\]/);
  }
  const ns = owc("sql", "SELECT CAST(observed_at AS BIGINT) AS ns FROM captures WHERE site = '127.0.0.1'").split("\n")[1].trim();
  const exact = { ...item, began: ns, ended: ns, pattern: "http://*.127.0.0.1:42/*/here?q=*" };
  assert.match(owc("sql", capturesSql(exact, filters)), /\(1 row,.*Holder for 127\.0\.0\.1/);
  assert.match(owc("sql", capturesSql({ ...exact, began: String(BigInt(ns) + 1n), ended: null }, filters)), /\(0 rows,/);
  assert.match(owc("sql", activitySql({ ...item, ended: String(BigInt(ns) - 1n) })), /\(0 rows,/);
});

test("the crawl meter fills by places used, not by captures", () => {
  const { CrawlTileMeter } = loader({})("@/components/tile-meters");
  const lit = (props) => {
    const html = renderToStaticMarkup(createElement(CrawlTileMeter, { active: true, tiles: 10, ...props }));
    return [html.split("bg-foreground/90").length - 1, html.split("bg-foreground/34").length - 1];
  };
  assert.deepEqual(lit({ indexed: 10, awaiting: 0, captured: 10, places: 5, limit: 10 }), [5, 0]);
  assert.deepEqual(lit({ indexed: 5, awaiting: 5, captured: 10, places: 4, limit: 10 }), [2, 2]);
  assert.deepEqual(lit({ indexed: 5, awaiting: 0, captured: 5, limit: 10 }), [5, 0]);
});
