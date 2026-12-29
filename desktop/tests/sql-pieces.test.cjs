const assert = require("node:assert/strict");
const { test } = require("node:test");
const { highlightSqlSegments } = require("./loader.cjs")({})("@/features/query/sql-code");

function coloured(source, kind) {
  return highlightSqlSegments(source).filter((segment) => segment.className === `sql-${kind}`).map((segment) => segment.text).join(" ");
}

test("SQL colours come from the query’s structure, not from words in text, comments or quoted names", () => {
  const source = `SELECT max(p.text) AS "sum(x)", "from old" -- from here join(there)
    FROM dom t JOIN "my view" v USING (capture_id), hosts AS h /* join elsewhere */
    WHERE url LIKE '%from travel%' AND name IN ('a') AND h.site IS DISTINCT FROM v.site
      AND EXISTS (SELECT 1 FROM views.prices) AND extract(year FROM observed_at) > 2025`;
  assert.equal(coloured(source, "table"), `dom "my view" hosts views prices`);
  assert.equal(coloured(source, "called"), "max extract");
  assert.equal(highlightSqlSegments(source).map((segment) => segment.text).join(""), source);
});
