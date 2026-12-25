const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

const holder = "Holder for toscrape.com: b46db9284e62455cd7b348e6dad16b5f0ebba9913997d0826baa288fa7cebbff.";

test("the SQL results header stays short when the answer is complete and says what is missing when it is not", () => {
  const { ResultsTable } = loader({
    "@/app/research": { useOptionalResearch: () => null },
    "@/components/data-table": { DataTable: () => null },
    "@/lib/native": {},
  })("@/features/query/results-table");
  const render = (coverage, indexingUncertain, rows = [["A"]]) => {
    const { window } = new JSDOM(
      renderToStaticMarkup(
        createElement(ResultsTable, { result: { columns: ["title"], rows, coverage, indexingUncertain, elapsedMs: 254 } }),
      ),
    );
    const { document } = window;
    return {
      status: document.querySelector("[role=status]")?.textContent ?? null,
      detail: document.querySelector("[title*='peers answered']")?.title,
    };
  };

  const complete = `1 of 1 peers answered. Coverage: 1,197 of 1,197 archived captures. ${holder}`;
  assert.deepEqual(render(complete, false), { status: null, detail: complete });

  const indexing = "1 of 1 peers answered. Coverage: 97 of 100 archived captures. 3 awaiting indexing.";
  assert.deepEqual(render(`${indexing} ${holder}`, true), { status: `· ${indexing}`, detail: `${indexing} ${holder}` });

  const missing = "1 of 2 peers answered. Missing sites: missing.test. Coverage: 5 of 5 archived captures.";
  assert.equal(render(missing, true).status, `· ${missing}`);

  const nothing = "1 of 1 peers answered. No captures on the answering holders.";
  assert.equal(render(nothing, false, []).status, `· ${nothing}`);
});
