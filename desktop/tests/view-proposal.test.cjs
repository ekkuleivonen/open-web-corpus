const assert = require("node:assert/strict");
const { test } = require("node:test");
const loader = require("./loader.cjs");

const { placePanel } = loader({})("@/features/browse/panel");
const proposals = loader({})("@/features/browse/view-proposal");

test("the panel sits below the highlight, above it when there is no room, and always inside the window", () => {
  const panel = { width: 300, height: 200 };
  const window = { width: 1000, height: 700 };
  assert.deepEqual(placePanel({ top: 100, bottom: 120, left: 400 }, panel, window), { top: 128, left: 400 });
  assert.deepEqual(placePanel({ top: 600, bottom: 620, left: 900 }, panel, window), { top: 392, left: 692 });
  assert.deepEqual(placePanel({ top: 50, bottom: 680, left: -20 }, panel, window), { top: 468, left: 8 });
});

test("a proposal takes its name from the first line only when that line is just a name", () => {
  const read = (text) => proposals.readViewProposal({ items: [{ kind: "assistant", text }] });
  assert.deepEqual(read("Books.\n\n```sql\n-- books\nSELECT 1;\n```"), { sql: "SELECT 1", name: "books", description: "Books." });
  assert.deepEqual(read("```sql\n-- all the books\nSELECT 1\n```"), { sql: "-- all the books\nSELECT 1", name: "", description: "" });
  assert.equal(read("No parsed rows."), "No parsed rows.");
});

test("a preview runs the proposed SQL as it is, and an update compares the old columns", () => {
  assert.equal(proposals.previewSql("SELECT 1 -- one"), "SELECT * FROM (\nSELECT 1 -- one\n) AS proposal LIMIT 5");
  assert.match(proposals.previewCountSql("SELECT 1", ["url"]), /count\(DISTINCT url\) AS pages/);
  assert.match(proposals.previewCountSql("SELECT 1", ["title"]), /NULL AS pages/);
  assert.equal(
    proposals.lostRowsSql("books", "SELECT 1", ["a", 'b"c']),
    'SELECT count(*) AS lost FROM (\nSELECT "a", "b""c" FROM views.books\nEXCEPT\nSELECT "a", "b""c" FROM (\nSELECT 1\n) AS proposal\n) AS missing',
  );
});

test("views for this site come first, and views that cannot be extended say why", () => {
  const view = (name, sql, error = null) => ({ name, sql, error });
  const choices = proposals.viewChoices(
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
