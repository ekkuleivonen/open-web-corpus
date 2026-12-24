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
const { activity, activitySql, outcomes, capturesSql } = captures;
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
const filters = { outcome: "", flagged: false };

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
    assert.equal(activity(rows(db, activitySql(item))).total.captures, result.length);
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

test("repeated fetchers, gaps and overlapping flags agree with the bounded preview and editor SQL", (t) => {
  const { db, add } = database(t);
  const item = { ...crawl, began: "1000000", ended: "4000000" };
  const url = "https://example.org/";
  add(1, url, 1000000, 302);
  add(2, url, 1000000, null, "vps", 1);
  add(3, url, 4000000, 200, "vps", 1);
  add(4, url, 5000000, 200, "alice", 1);
  for (let i = 0; i < 30; i++) add(10 + i, url, 4000000);
  const groups = rows(db, activitySql(item));
  const data = activity(groups);
  assert.equal(data.total.peers.size, 2);
  assert.deepEqual(data.total.peers.get("vps"), { peer: "vps", fleet: "my", captures: 2 });
  assert.equal(data.total.peers.get("alice").captures, 31);
  assert.equal(data.buckets[0].peers.size, 2);
  assert.equal(data.buckets[1].captures, 0);
  assert.equal(data.buckets.at(-1).peers.get("vps").captures, 1);
  assert.equal(data.flagged, 2);
  assert.equal(data.counts[outcomes.indexOf("No response")], 1);
  assert.equal(data.counts[outcomes.indexOf("3xx")], 1);
  assert.equal(data.counts[outcomes.indexOf("2xx")], 31);
  for (const flagged of [false, true]) {
    for (const outcome of ["", ...outcomes]) {
      const sql = capturesSql(item, { outcome, flagged });
      assert.match(sql, /ORDER BY observed_at DESC, capture_id\s+LIMIT 1000$/);
      const selected = rows(db, sql);
      if (flagged && outcome === "2xx") assert.deepEqual(selected.map((r) => r.at(-1)), [3]);
      if (!flagged && !outcome) assert.equal(selected.length, 33);
      const preview = rows(db, capturesSql(item, { outcome, flagged }, true));
      assert.deepEqual(preview, selected.slice(0, 15).map((row) => row.slice(0, 4)));
    }
  }
  assert.throws(() => activity(Array(8193).fill(groups[0])), /Too many/);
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
    const answer = { rows: [], coverage: "first" };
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
    calls[3].resolve({ ...answer, coverage: "current" });
    calls[1].resolve(answer);
    calls[2].resolve(answer);
    await Promise.all([pending, client.fetchQuery(next)]);
    assert.equal(observer.getCurrentResult().data.coverage, "current");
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

test("activity charts scale independently but share one selected interval and only peers in this fleet get a badge", () => {
  const { CrawlActivity } = load("activity", {
    "@/components/ui/button": {},
    "@/lib/text": load("../../lib/text"),
    "./display": display,
  });
  const chart = (rows) => renderToStaticMarkup(createElement(display.PeerNames.Provider, { value: () => "Helsinki" },
    createElement(CrawlActivity, { data: activity(rows), fleet: "mine" })));
  const html = chart([
    [1000, 1001, 0, "vps", "mine", 10, 0],
    [1000, 1001, 1, "vps", "mine", 1, 0],
    [1000, 1001, 1, "alice", "other", 2, 0],
  ]);
  assert.match(html, /aria-label="Captures: 0 to 10"/);
  assert.match(html, /aria-label="Fetching peers: 0 to 2"/);
  assert.deepEqual(html.match(/data-lit="\d+"/g), ['data-lit="5"', 'data-lit="2"', 'data-lit="1"', 'data-lit="2"']);
  assert.doesNotMatch(html, /owc-matrix-cell/);
  assert.equal(html.match(/type="range"/g).length, 1);
  assert.match(html, /aria-valuetext="[^"]+3 captures · 2 fetching peers"/);
  assert.match(html, /2 peers · 13 captures/);
  const [mine, other] = html.split("<tbody>")[1].split("</tr>");
  assert.match(mine, /Helsinki.*Copy peer ID: vps.*Yours.*<td>1<\/td><td>11<\/td>/);
  assert.match(other, /alice.*<td>2<\/td><td>2<\/td>/);
  assert.doesNotMatch(other, /Yours|fleet|Helsinki/i);
  const single = chart([[1000, 1000, 0, "vps", "mine", 1, 0]]);
  assert.doesNotMatch(single, /type="range"|data-lit/);
  assert.match(single, /1 capture · 1 fetching peer/);
});

test("capture previews inherit only matching coverage and keep an indexing warning beside empty results", () => {
  const groups = { isSuccess: true, data: { value: activity([]), coverage: "Indexed" } };
  const { CaptureDetails } = load("capture-details", {
    "@tanstack/react-query": { useQuery: (answer) => answer },
    "@/app/session": { useOpenQuery: () => null },
    "@/components/layout/screen": { InspectorSection: "section" },
    "./activity": {},
    "./captures": load("captures"),
    "./queries": { activityQuery: () => groups, previewQuery: (_, crawl) => crawl.preview },
  });
  function show(coverage, uncertain) {
    const preview = { isSuccess: true, data: { value: [], coverage, uncertain } };
    return renderToStaticMarkup(createElement(CaptureDetails, { crawl: { ...crawl, saved: 0, preview } }));
  }
  assert.equal(show("Indexed").match(/Indexed/g).length, 1);
  const pending = show("Indexing pending", true);
  assert.match(pending, /Indexed.*Indexing pending.*Check indexing before ruling out/);
  assert.doesNotMatch(pending, /No matching captures/);
});

const layout = {
  Screen: ({ actions, inspector, children }) => createElement("section", null, actions, children, inspector),
  EmptyState: "p", Inspector: ({ children }) => createElement("aside", null, children), InspectorButton: () => null,
  InspectorSection: "section", PropertyList: ({ rows }) => rows.map(([name, value]) => createElement("div", { key: name }, name, value)),
};
const detailImports = {
  "@/components/layout/screen": layout,
  "@/features/peer/details": { RecentLogs: ({ logs }) => logs.join(" ") },
  "@/features/peer/fleet": { members: () => ["here", "vps"], inspection: ({ peerId }) => ({ queryKey: ["fleet", peerId], queryFn: async () => ({ logs: [`logs from ${peerId}`] }) }) },
  "@tanstack/react-router": { Link: ({ to, children }) => createElement("a", { href: to }, children) },
  "@/app/session": {}, "@/lib/native": {}, "./history": history, "./display": display,
  "./capture-details": { CaptureDetails: ({ children }) => children },
};
const peer = { peerId: "here", fleetId: "mine", fleetIds: { here: "mine", vps: "mine" }, networkId: "test" };

test("a lifecycle survives missing replies without claiming zero captures or indexing", () => {
  const { CrawlDetails } = load("details", detailImports);
  const show = (status, starter = "vps") => renderToStaticMarkup(createElement(CrawlDetails, {
    crawl: summary({ ...fleetCrawl, starter }, status), peer, now: 1798000123000,
  }));
  const none = { ...progress, partial: true, archive_answered: 0, places: 0, redirects: 0, flagged: 0, moved: null, lost: false, captures: 0, ready_captures: 0 };
  for (const state of ["StillCollecting", "LimitReached", "Finished"]) {
    const html = show({ ...none, state });
    assert.ok(html.includes(history.statuses[state] + " · Partial"));
    assert.match(html, /Saved<\/div><div[^>]*>Progress unknown<.*Indexed<\/div><div[^>]*>—</);
    assert.doesNotMatch(html, /redirects|awaiting indexing/);
  }
  const noIndex = { ...progress, partial: true, index_answered: 0, ready_captures: 0 };
  assert.match(show(noIndex), /Saved<\/div><div[^>]*>12<.*Indexing unknown.*2 redirects · 1 flagged/);
  assert.match(show({ ...noIndex, indexers: 0 }), /Indexed<\/div><div[^>]*>0</);
  assert.match(show(progress, "here"), /Indexed<\/div><div[^>]*>9<.*2 redirects · 1 flagged.*href="\/logs".*Crawl copies2 of 2.*End note copies1 of 2.*Archiver replies2 of 2.*Both/);
  assert.match(show({ ...progress, moved: "https://new.example/" }), /has moved to https:\/\/new\.example\/, outside the pattern/);
  assert.match(show({ ...progress, lost: true }), /do not lead to a page/);
  assert.match(show({ ...progress, crawl_copies: 1 }), /Crawl copies1 of 2 · Not durable yet/);
  assert.match(show({ ...progress, archivers: 3 }), /Archive copies1 of 3 · Not durable yet/);
  assert.match(show(none), /Archive copiesUnknown/);
  assert.match(show({ ...progress, archive_copies: 2, archive_fleets: 2 }), /Fleets with a copy2/);
  assert.doesNotMatch(show({ ...progress, end_note_copies: 2, archive_copies: 2 }), /Not durable yet/);
  assert.doesNotMatch(show(progress, null), /Starter logs/);
  const unknown = { ...none, state: "Unknown", pattern: null, began: null };
  assert.match(show(unknown), /example.org\/\*.*Progress unknown/);
  assert.match(show(null), /example.org\/\*.*Progress unavailable/);
  assert.equal(summary(fleetCrawl, unknown).began, fleetCrawl.began);
  assert.equal(summary(fleetCrawl, null).from, fleetCrawl.from);
  assert.equal(summary(fleetCrawl, unknown).limit, fleetCrawl.limit);
  assert.equal(summary(fleetCrawl, undefined).status, "Pending");
});

test("a slow lookup does not hide fleet rows; keyboard selection, remote logs, repeat and an unknown watch use the right peer and key", async (t) => {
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
  let repeat, draft;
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
    sql: async (sql) => { calls.push(sql); return { rows: [], coverage: "" }; },
  };
  const { createStore } = loader({})("@/lib/store");
  const session = { watchedCrawl: createStore(null), openNewCrawl: (scope, initial) => { repeat = { scope, initial }; }, useOpenQuery: (origin, scope) => (sql) => { draft = { origin, scope, sql }; } };
  const queries = load("queries", { "@/lib/control": { control }, "@/features/peer/queries": {}, "./history": history, "./captures": captures });
  const captureDetails = load("capture-details", {
    "@/components/layout/screen": layout, "@/app/session": session, "./queries": queries, "./captures": captures, "./activity": {},
  });
  const details = load("details", { ...detailImports, "./capture-details": captureDetails, "@/app/session": session });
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
  assert.ok(document.querySelector("aside a") === null);
  await click("Starter logs");
  assert.match(document.querySelector("aside").textContent, /logs from vps/);
  await click("Open in SQL");
  assert.deepEqual(draft, { origin: "/crawls", scope: { generation: 3, networkId: "test" }, sql: capturesSql(crawl, filters) });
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
  assert.deepEqual(calls.slice(2), [[{ generation: 3, networkId: "test" }, "example.org/other"]]);
  assert.match(document.querySelector('[aria-selected="true"]').textContent, /example.org\/other/);
  assert.match(document.querySelector("aside").textContent, /Progress unknown.*pattern and start time/);
});

test("the desktop peer runs preview, editor and activity SQL and excludes adjacent nanoseconds", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const owc = require("./peer.cjs")(t);
  const address = "https://127.0.0.1/a'b.%25_+($)[x]/here?q=1";
  owc("crawl", address, "--limit", "1");
  const { fleetId, peerId } = JSON.parse(owc("status", "--json")).peer;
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
  assert.deepEqual(group.slice(2, 8), ["0", peerId, fleetId, "1", "1", "1"]);
  for (const preview of [true, false]) {
    const sql = capturesSql(item, { outcome: "No response", flagged: true }, preview);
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

test("choosing an interval updates both readings and keeps the selected fetchers when a chart is hidden", async (t) => {
  const { JSDOM } = require("jsdom");
  const { act } = require("react");
  const { window } = new JSDOM("<main></main>");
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
  const { CrawlActivity } = load("activity", { "./display": display });
  const data = activity([[1000, 1001, 0, "a", "one", 180, 0], [1000, 1001, 1, "b", "two", 3, 0]]);
  await act(async () => root.render(createElement(CrawlActivity, { data, fleet: "one" })));
  const slider = document.querySelector('input[type="range"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(slider, "0");
    slider.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.match(slider.getAttribute("aria-valuetext"), /180 captures · 1 fetching peer/);
  assert.deepEqual([...document.querySelectorAll("[data-lit]")].map((c) => c.getAttribute("class").includes("info")), [true, false, true, false]);
  await act(async () => root.render(createElement(CrawlActivity, { data, fleet: "one", live: true })));
  const pulsing = [...document.querySelectorAll("[class*='owc-matrix-cell']")];
  assert.deepEqual(pulsing.map((tile) => tile.parentNode.previousElementSibling !== null && tile.parentNode.nextElementSibling === null), [true, true]);
  await act(async () => document.querySelector('[title="Hide captures"]').click());
  assert.deepEqual([...document.querySelectorAll('[role="img"]')].map((c) => c.getAttribute("aria-label")), ["Fetching peers: 0 to 1"]);
  assert.equal(slider.value, "0");
  assert.equal(document.querySelector("tbody td:nth-child(2)").textContent, "180");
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
