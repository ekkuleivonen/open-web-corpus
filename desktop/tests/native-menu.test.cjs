const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const ts = require("typescript");

test("a native menu cannot act on a connection selected after it opened", async () => {
  let generation = 1;
  let actions = 0;
  let menuItems;
  const modules = {
    "@tauri-apps/api/core": {},
    "@tauri-apps/api/event": {},
    "@tauri-apps/api/menu": {
      Menu: {
        new: async ({ items }) => {
          menuItems = items;
          return { popup: async () => {}, close: async () => {} };
        },
      },
    },
    react: {},
    "@/lib/control": { connectionGeneration: () => generation },
  };
  const context = {
    exports: {},
    require: (name) => modules[name],
    navigator: { userAgent: "Mac" },
  };
  const source = fs.readFileSync(path.join(__dirname, "../src/lib/native/index.ts"), "utf8");
  const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  vm.runInNewContext(compiled.outputText, context);
  const items = [{ label: "Approve", action: () => actions++ }];
  await context.exports.showContextMenu(items);
  menuItems[0].action();
  assert.equal(actions, 1);
  generation++;
  menuItems[0].action();
  assert.equal(actions, 1);
  await context.exports.showContextMenu(items);
  menuItems[0].action();
  assert.equal(actions, 2);
});
