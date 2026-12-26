const assert = require("node:assert/strict");
const { test } = require("node:test");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

const { buildTimelineEntries, WorkLogFoldRow } = loader({})("@/features/agent/work-log");

const user = (endedAt) => ({ id: "ask", kind: "user", text: "Go", contexts: [], startedAt: 1000, endedAt });
const say = (id) => ({ id, kind: "assistant", text: id, streaming: false });
const sql = (sqlNumber, status = "done") => ({
  id: `sql-${sqlNumber}`,
  kind: "sql",
  toolCallId: `call-${sqlNumber}`,
  sqlNumber,
  query: "SELECT 1",
  status,
});
const check = { id: "check", kind: "tool", toolCallId: "call-check", toolName: "status", summary: "Checked", status: "done" };

const shape = (items, busy) =>
  buildTimelineEntries(items, busy).map((entry) =>
    entry.kind === "fold" ? entry.items.map((item) => item.id) : entry.item.id,
  );
const labels = (items, busy) =>
  buildTimelineEntries(items, busy)
    .filter((entry) => entry.kind === "fold")
    .map((group) =>
      renderToStaticMarkup(
        createElement(WorkLogFoldRow, { group, expanded: false, onToggle() {}, onOpenSql() {} }),
      ).replace(/<[^>]*>/g, ""),
    );

test("finished calls in a row fold while the agent works, and running, failed and single calls stay visible", () => {
  const working = [user(null), sql(1), sql(2), check, say("text"), sql(3), sql(4, "error"), sql(5), sql(6), sql(7, "running")];
  assert.deepEqual(shape(working, true), [
    "ask",
    ["sql-1", "sql-2", "check"],
    "text",
    "sql-3",
    "sql-4",
    ["sql-5", "sql-6"],
    "sql-7",
  ]);
  assert.deepEqual(labels(working, true), ["Ran 2 SQL queries and 1 other step", "Ran 2 SQL queries"]);
});

test("a fold keeps its place as calls join it, so one the user opened stays open", () => {
  const fold = (...items) => buildTimelineEntries([user(null), ...items], true).find((entry) => entry.kind === "fold").id;
  assert.equal(fold(sql(1), sql(2)), fold(sql(1), sql(2), sql(3)));
});

test("a turn's time shows on its fold only when it has one", () => {
  assert.deepEqual(labels([user(24000), sql(1), sql(2)], false), ["Ran 2 SQL queries · Worked for 23s"]);
  assert.deepEqual(labels([user(24000), sql(1), sql(2), say("text"), sql(3), sql(4)], false), ["Ran 2 SQL queries", "Ran 2 SQL queries"]);
});
