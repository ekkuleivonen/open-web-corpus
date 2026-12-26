const assert = require("node:assert/strict");
const { test } = require("node:test");
const loader = require("./loader.cjs");

const load = loader({});
const state = load("@/features/agent/state");
const { placePanel, previewCountSql, previewSql, recordPhase, lostRowsSql, recordPrompt, viewChoices } = load("@/features/browse/record");

test("the panel sits below the highlight, above it when there is no room, and always inside the window", () => {
  const panel = { width: 300, height: 200 };
  const window = { width: 1000, height: 700 };
  assert.deepEqual(placePanel({ top: 100, bottom: 120, left: 400 }, panel, window), { top: 128, left: 400 });
  assert.deepEqual(placePanel({ top: 600, bottom: 620, left: 900 }, panel, window), { top: 392, left: 692 });
  assert.deepEqual(placePanel({ top: 50, bottom: 680, left: -20 }, panel, window), { top: 468, left: 8 });
  assert.deepEqual(placePanel(null, panel, window), { top: 468, left: 692 });
  assert.deepEqual(placePanel(null, panel, { width: 200, height: 100 }), { top: 8, left: 8 });
});

test("the phase follows the latest request in the chat", () => {
  const run = (tab, ...events) => events.reduce((current, event) => state.applyAgentEvent(current, event, 1), tab);
  const save = { type: "permissionRequest", requestId: "p1", toolName: "mcp__owc__save_view", rawInput: { name: "books", sql: "SELECT 1" } };
  let tab = { ...state.createAgentTab("r", { task: "viewAuthor" }), sessionId: "s" };
  assert.equal(recordPhase(tab).kind, "working");
  assert.equal(recordPhase({ ...tab, draft: "Find it" }).kind, "noHarness");
  tab = state.startAgentTurn(tab, "Find it", [], false, 1);
  tab = run(tab, { type: "toolCall", id: "q1", name: "mcp__owc__sql", rawInput: { query: "SELECT 1" } });
  assert.deepEqual(recordPhase(tab), { kind: "working", queries: 1 });
  tab = run(tab, save);
  assert.equal(recordPhase(tab).proposal.name, "books");

  const second = run(tab, { ...save, requestId: "p2", rawInput: { name: "other", sql: "SELECT 2" } });
  assert.equal(recordPhase(second).proposal.name, "books");
  assert.equal(recordPhase(state.updateAgentPermissionState(second, "p1", "declined")).proposal.name, "other");

  const declined = run(
    state.updateAgentPermissionState(tab, "p1", "declined"),
    { type: "textDelta", text: "What should change?" },
    { type: "turnDone", stopReason: "end_turn" },
  );
  assert.deepEqual(recordPhase(declined), { kind: "answer", text: "What should change?" });
  assert.deepEqual(recordPhase(state.startAgentTurn(declined, "No price", [], false, 2)), { kind: "working", queries: 0 });

  const approved = state.updateAgentPermissionState(tab, "p1", "approved");
  assert.equal(recordPhase(approved).kind, "working");
  const done = (status) => run(approved, { type: "toolCallUpdate", id: "v1", name: "mcp__owc__save_view", status, outputText: "x" });
  assert.deepEqual(recordPhase(done("completed")), { kind: "saved", name: "books" });
  assert.equal(recordPhase(done("failed")).kind, "working");
  assert.equal(recordPhase(run(approved, { type: "turnError", message: "Not signed in" })).kind, "error");
});

test("the request names the view and keeps the comment apart, and the preview runs the proposed SQL as it is", () => {
  assert.equal(
    recordPrompt("books", " only price "),
    "Add what I highlighted to the existing fleet view views.books.\n\nWhat I want: only price",
  );
  assert.doesNotMatch(recordPrompt(null, " "), /What I want/);
  assert.equal(previewSql("SELECT 1 -- one ;\n;"), "SELECT * FROM (\nSELECT 1 -- one ;\n\n) AS record LIMIT 5");
  assert.match(previewCountSql("SELECT 1", ["url"]), /count\(DISTINCT url\) AS pages/);
  assert.equal(
    lostRowsSql("books", "SELECT 1", ["a", 'b"c']),
    'SELECT count(*) AS lost FROM (\nSELECT "a", "b""c" FROM views.books\nEXCEPT\nSELECT "a", "b""c" FROM (\nSELECT 1\n) AS record\n) AS missing',
  );
  assert.match(previewCountSql("SELECT 1", ["title"]), /NULL AS pages/);
});

test("views for this site come first, and views that cannot be extended say why", () => {
  const view = (name, sql, error = null) => ({ name, sql, error });
  const choices = viewChoices(
    [view("a", "SELECT 1"), view("b", "x".repeat(5000)), view("c", "SELECT 1", "gone"), view("z", "site = 'acme.example'")],
    "acme.example",
  );
  assert.deepEqual(choices.map((choice) => [choice.view.name, choice.blocked]), [
    ["z", null],
    ["a", null],
    ["b", "SQL too long"],
    ["c", "broken"],
  ]);
});
