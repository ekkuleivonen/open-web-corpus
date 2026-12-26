const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const compiled = new Map();

function compile(fileName) {
  if (!compiled.has(fileName)) {
    const { outputText } = ts.transpileModule(fs.readFileSync(fileName, "utf8"), {
      fileName,
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    });
    compiled.set(fileName, outputText);
  }
  return compiled.get(fileName);
}

function loader(modules) {
  function load(id) {
    if (modules[id]) return modules[id];
    if (!id.startsWith("@/")) return require(id);
    const base = path.join(__dirname, "../src", id.slice(2));
    if (id.endsWith(".json")) return require(base);
    const fileName = fs.existsSync(`${base}.tsx`)
      ? `${base}.tsx`
      : fs.existsSync(`${base}.ts`)
        ? `${base}.ts`
        : fs.existsSync(path.join(base, "index.tsx"))
          ? path.join(base, "index.tsx")
          : path.join(base, "index.ts");
    const exports = {};
    new Function("exports", "require", compile(fileName))(exports, load);
    return exports;
  }
  return load;
}

module.exports = loader;
