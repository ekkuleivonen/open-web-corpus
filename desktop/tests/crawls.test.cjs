const assert = require("node:assert/strict");
const { DatabaseSync } = require("node:sqlite");
const { test } = require("node:test");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");

const loader = require("./loader.cjs");
const load = (name, imports = {}) => loader(imports)(`@/features/crawls/${name}`);

const history = load("history");
const { initialHistory, historySql, changeHistory, summaries, pageSize } = history;
const { activity, activitySql, outcomes, capturesSql } = load("captures");

function rows(db, sql) {
  const statement = db.prepare(sql);
  statement.setReturnArrays(true);
  return statement.all();
}

test("the whole filtered history has stable pages in both directions, even with ties", () => {
  const db = new DatabaseSync(":memory:");
  db.function("now", () => 500);
  db.exec("CREATE TABLE crawls(crawl, pattern, status, archived, indexed, started_at, updated_at, finished_at, capture_limit, peer, fleet_id)");
  const records = Array.from({ length: 88 }, (_, i) => {
    const peer = ["laptop", "vps", "alice"][i % 3];
    const started = 100 + i % 5;
    const finished = i % 4 ? 200 + i % 7 : null;
    const status = finished ? "completed" : "crawling";
    const pattern = i % 2 ? "example.org/*" : "example.org/a'b%_";
    const saved = i % 9 + 10;
    const indexed = finished ? saved : i % 6;
    const updated = finished ?? started + i % 6;
    const id = `${(500 - i).toString(16)}p1`;
    db.prepare("INSERT INTO crawls VALUES(?,?,?,?,?,?,?,?,?,?,?)").run(id, pattern, status, saved, indexed, started, updated, finished, 1000, peer, peer === "alice" ? "other" : "my");
    return { id, pattern, status, saved, indexed, started, updated, duration: (finished ?? 500) - started, peer };
  });
  function all(options) {
    const result = [];
    for (let page = 1; page <= 4; page++) {
      const answer = rows(db, historySql({ ...initialHistory, ...options, page }, "my"));
      assert.ok(answer.length <= pageSize + 1);
      result.push(...summaries(answer).map((s) => s.id));
      if (answer.length <= pageSize) break;
    }
    return result;
  }
  const ids = (list) => list.map((r) => r.id);
  const compare = (a, b) => Number(a > b) - Number(a < b);
  const activeFirst = (a, b) => compare(a.status !== "crawling", b.status !== "crawling") || b.started - a.started || compare(a.id, b.id);
  assert.deepEqual(all({}), ids(records.toSorted(activeFirst)));
  for (const key of ["pattern", "status", "saved", "indexed", "started", "updated", "duration"]) {
    for (const descending of [true, false]) {
      const sorted = records.toSorted((a, b) => (descending ? -1 : 1) * compare(a[key], b[key]) || compare(a.id, b.id));
      const later = { ...initialHistory, page: 3 };
      const options = changeHistory(later, { sort: { key, descending } });
      assert.equal(options.page, 1);
      assert.deepEqual(all(options), ids(sorted));
    }
  }
  const mine = records.filter((r) => r.peer !== "alice");
  assert.deepEqual(all({ mine: true }), ids(mine.toSorted(activeFirst)));
  const filtered = mine.filter((r) => r.status === "completed" && r.pattern.endsWith("a'b%_"));
  assert.deepEqual(all({ mine: true, pattern: "A'b%_", status: "completed" }), ids(filtered.toSorted(activeFirst)));
  assert.deepEqual(all({ pattern: "' OR true --" }), []);
  db.close();
});

test("repeated fetchers, gaps and overlapping flags agree with the bounded preview and exact crawl SQL", () => {
  const db = new DatabaseSync(":memory:");
  db.function("date_part", (_, time) => time);
  db.exec("CREATE TABLE captures(crawl, capture_id, url, observed_at, http_status, flags, flagged, peer, fleet_id)");
  const add = (id, time, status, peer, flagged = 0, crawl = "1p1") => db.prepare("INSERT INTO captures VALUES(?,?,?,?,?,?,?,?,?)")
    .run(crawl, id, "https://example.org/", time, status, flagged ? '["blocked"]' : "[]", flagged, peer, peer === "vps" ? "my" : "other");
  add(1, 1, 302, "alice");
  add(2, 1, null, "vps", 1);
  add(3, 4, 200, "vps", 1);
  add(4, 5, 200, "alice", 1, "2p1");
  for (let i = 0; i < 30; i++) add(10 + i, 4, 200, "alice");
  const groups = rows(db, activitySql("1p1"));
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
      const sql = capturesSql("1p1", { outcome, flagged });
      assert.match(sql, /ORDER BY observed_at DESC, capture_id\s+LIMIT 1000$/);
      const selected = rows(db, sql);
      if (flagged && outcome === "2xx") assert.deepEqual(selected.map((r) => r.at(-1)), [3]);
      if (!flagged && !outcome) assert.equal(selected.length, 33);
      const preview = rows(db, capturesSql("1p1", { outcome, flagged }, true));
      assert.deepEqual(preview, selected.slice(0, 15).map((row) => row.slice(0, 4)));
    }
  }
  assert.deepEqual(rows(db, capturesSql("' OR true --", { outcome: "", flagged: false })), []);
  assert.throws(() => activity(Array(8193).fill(groups[0])), /Too many/);
  db.close();
});

test("summary refreshes reuse historical activity and switching crawl or network discards late capture replies", async () => {
  const { QueryClient, QueryObserver } = require("@tanstack/react-query");
  const calls = [];
  const control = { sql: (sql, signal, scope) => new Promise((resolve) => calls.push({ sql, signal, scope, resolve })) };
  const { activityQuery, historyQuery } = load("queries", {
    "@/lib/control": { control },
    "@/features/peer/queries": {},
    "./history": history,
    "./captures": load("captures"),
  });
  const client = new QueryClient();
  const scope = { generation: 1, networkId: "first" };
  const crawl = { id: "1p1", status: "completed", indexed: 1, saved: 1 };
  const first = activityQuery(scope, crawl);
  const observer = new QueryObserver(client, first);
  const stop = observer.subscribe(() => {});
  try {
    const answer = { rows: [], coverage: "first" };
    calls[0].resolve(answer);
    await client.fetchQuery(first);
    const list = historyQuery(scope, "mine", initialHistory, false);
    const page = client.fetchQuery(list);
    calls[1].resolve({ ...answer, incompleteSummaries: true });
    assert.equal((await page).incomplete, true);
    assert.doesNotMatch(calls[1].sql, /captures/);
    observer.setOptions(activityQuery(scope, { ...crawl }));
    assert.equal(observer.getCurrentResult().isStale, false);
    assert.equal(calls.length, 2);
    const changed = activityQuery(scope, { ...crawl, indexed: 2 });
    const state = client.getQueryState(first.queryKey);
    assert.equal(first.refetchInterval({ state }), false);
    assert.equal(changed.refetchInterval({ state }), 30000);
    assert.equal(changed.refetchInterval({ state: { ...state, status: "error" } }), false);
    const pending = observer.refetch();
    const other = { ...crawl, id: "2p1" };
    observer.setOptions(activityQuery(scope, other));
    assert.equal(calls[2].signal.aborted, true);
    assert.equal(observer.getCurrentResult().data, undefined);
    const network = { ...scope, networkId: "second" };
    const next = activityQuery(network, other);
    observer.setOptions(next);
    assert.equal(calls[3].signal.aborted, true);
    assert.deepEqual(calls[4].scope, network);
    calls[4].resolve({ ...answer, coverage: "current" });
    calls[2].resolve(answer);
    calls[3].resolve(answer);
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
  assert.match(time(), />15 Dec 2026, 14:34:12\s[^<]+<\/time>/);
  assert.match(time({ short: true }), /title="15 Dec 2026, 14:34:12.123456789 /);
  assert.match(time({ short: true }), />15 Dec, 14:34\s[^<]+<\/time>/);
  assert.match(time({ exact: true, short: true }), />14:34:12\.123456789\s[^<]+<\/time>/);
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
  assert.equal(html.match(/<polyline /g).length, 2);
  assert.equal(html.match(/type="range"/g).length, 1);
  assert.match(html, /aria-valuetext="[^"]+3 captures · 2 fetching peers"/);
  assert.match(html, /2 peers · 13 captures/);
  const [mine, other] = html.split("<tbody>")[1].split("</tr>");
  assert.match(mine, /Helsinki.*Copy peer ID: vps.*Yours.*<td>1<\/td><td>11<\/td>/);
  assert.match(other, /alice.*<td>2<\/td><td>2<\/td>/);
  assert.doesNotMatch(other, /Yours|fleet|Helsinki/i);
  const single = chart([[1000, 1000, 0, "vps", "mine", 1, 0]]);
  assert.doesNotMatch(single, /type="range"|polyline/);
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
    return renderToStaticMarkup(createElement(CaptureDetails, { crawl: { saved: 0, preview } }));
  }
  assert.equal(show("Indexed").match(/Indexed/g).length, 1);
  const pending = show("Indexing pending", true);
  assert.match(pending, /Indexed.*Indexing pending.*Check indexing before ruling out/);
  assert.doesNotMatch(pending, /No matching captures/);
});

test("Crawls starts with All crawls and never reports an incomplete lookup as no matches", () => {
  const { CrawlView, CrawlsScreen } = load("crawls-screen", {
    "@tanstack/react-query": { useQueryClient: () => ({}), useQuery: () => ({ data: { rows: [], incomplete: true } }) },
    "@/features/peer/fleet": { useKnownPeers: () => () => undefined },
    "@/app/session": {},
    "@/components/data-table": {},
    "@/components/layout/screen": { Screen: "main", EmptyState: "div", Inspector: "aside" },
    "@/components/ui/button": { Button: "button" },
    "@/components/ui/input": { Input: "input" },
    "@/components/ui/kbd": { Kbd: "kbd" },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: { generation: 1, peer: { networkId: "a" } } }) },
    "@/lib/control": {},
    "@/lib/native": { shortcut: () => "" },
    "@/lib/text": {},
    "./details": {},
    "./display": display,
    "./history": history,
    "./queries": { useRequests: () => [], historyQuery: () => ({}) },
  });
  const screen = renderToStaticMarkup(createElement(CrawlView, null, createElement(CrawlsScreen)));
  assert.match(screen, /aria-pressed="true"[^>]*>All crawls/);
  assert.match(screen, /Incomplete lookup/);
  assert.doesNotMatch(screen, /No crawls match/);
});

test("the desktop peer runs the list, activity, preview and editor SQL for a refused capture", { skip: !process.env.OWC_TEST_PEER }, (t) => {
  const owc = require("./peer.cjs")(t);
  owc("crawl", "https://127.0.0.1/*", "--limit", "1");
  const { fleetId, peerId } = JSON.parse(owc("status", "--json")).peer;
  const list = historySql({ ...initialHistory, mine: true, pattern: "127.0", status: "completed", sort: { key: "duration", descending: true } }, fleetId);
  const deadline = Date.now() + 15000;
  let id;
  do {
    id = owc("sql", list).match(/^([0-9a-f]+p\d+)\s+https:/m)?.[1];
  } while (!id && Date.now() < deadline);
  assert.ok(id, "expected the refused capture to finish indexing");
  assert.ok(owc("sql", historySql(initialHistory, fleetId)).includes(id));
  const group = owc("sql", activitySql(id)).split("\n")[1].trim().split(/\s+/);
  assert.deepEqual(group.slice(2, 8), ["0", peerId, fleetId, "1", "1", "1"]);
  for (const preview of [true, false]) {
    const sql = capturesSql(id, { outcome: "No response", flagged: true }, preview);
    assert.match(owc("sql", sql), /https:\/\/127\.0\.0\.1\/\s+NULL\s+\["refused"\]/);
  }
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
  assert.deepEqual([...document.querySelectorAll("circle")].map((c) => c.getAttribute("cx")), ["25%", "25%"]);
  await act(async () => document.querySelector('[title="Hide captures"]').click());
  assert.deepEqual([...document.querySelectorAll('[role="img"]')].map((c) => c.getAttribute("aria-label")), ["Fetching peers: 0 to 1"]);
  assert.equal(slider.value, "0");
  assert.equal(document.querySelector("tbody td:nth-child(2)").textContent, "180");
});
