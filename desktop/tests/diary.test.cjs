const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const ts = require("typescript");

global.window = {};
const queries = require("@tanstack/react-query");

test("switching peers drops the previous diary, its poll and a late reply", async () => {
  const calls = [];
  const control = {
    diary: (generation) => new Promise((resolve) => calls.push({ generation, resolve })),
  };
  const source = fs.readFileSync(path.join(__dirname, "../src/features/diary/queries.ts"), "utf8");
  const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  const context = { exports: {}, require: (name) => name === "@/lib/control" ? { control } : queries };
  vm.runInNewContext(compiled.outputText, context);
  const { diaryQuery } = context.exports;
  const client = new queries.QueryClient();
  const first = diaryQuery(1, false);
  const second = diaryQuery(2, false);
  const observer = new queries.QueryObserver(client, first);
  const stop = observer.subscribe(() => {});
  try {
    calls[0].resolve(["previous"]);
    await new Promise((resolve) => setImmediate(resolve));
    const pending = observer.refetch();
    assert.deepEqual(observer.getCurrentResult().data, ["previous"]);
    observer.setOptions(second);
    assert.equal(observer.getCurrentResult().data, undefined);
    assert.deepEqual(calls.map((c) => c.generation), [1, 1, 2]);
    calls[2].resolve(["current"]);
    calls[1].resolve(["late"]);
    await pending;
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.deepEqual(observer.getCurrentResult().data, ["current"]);
    assert.equal(client.getQueryData(first.queryKey), undefined);
    observer.setOptions(diaryQuery(2, true));
    await client.invalidateQueries();
    assert.equal(calls.length, 3);
    const refresh = observer.refetch();
    calls[3].resolve(["refreshed"]);
    assert.deepEqual((await refresh).data, ["refreshed"]);
  } finally {
    stop();
    client.clear();
  }
});
