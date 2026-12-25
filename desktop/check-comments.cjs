const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const root = path.join(__dirname, "..");
const files = execFileSync("git", ["ls-files", "-z", "*.ts", "*.tsx", "*.js", "*.cjs"], { cwd: root, encoding: "utf8" });
const found = new Set();
for (const name of files.split("\0").filter((name) => name && fs.existsSync(path.join(root, name)))) {
  const text = fs.readFileSync(path.join(root, name), "utf8");
  const source = ts.createSourceFile(name, text, ts.ScriptTarget.Latest, true);
  const visit = (node) => {
    if (node.kind !== ts.SyntaxKind.JsxText) {
      for (const at of [...(ts.getLeadingCommentRanges(text, node.pos) ?? []), ...(ts.getTrailingCommentRanges(text, node.end) ?? [])]) {
        found.add(`${name}:${source.getLineAndCharacterOfPosition(at.pos).line + 1}`);
      }
    }
    node.getChildren(source).forEach(visit);
  };
  visit(source);
}
if (found.size) {
  console.error(["comments are not allowed:", ...found].join("\n  "));
  process.exitCode = 1;
}
