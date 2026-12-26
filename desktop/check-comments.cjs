const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const root = path.join(__dirname, "..");
const files = execFileSync("git", ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.ts", "*.tsx", "*.js", "*.cjs"], { cwd: root, encoding: "utf8" });
const found = new Set();
for (const name of files.split("\0").filter((name) => name && fs.existsSync(path.join(root, name)))) {
  const text = fs.readFileSync(path.join(root, name), "utf8");
  const source = ts.createSourceFile(name, text, ts.ScriptTarget.Latest, true);
  const words = [];
  const comments = [];
  const visit = (node) => {
    if (node.kind === ts.SyntaxKind.JsxText) words.push(node);
    else comments.push(...(ts.getLeadingCommentRanges(text, node.pos) ?? []), ...(ts.getTrailingCommentRanges(text, node.end) ?? []));
    node.getChildren(source).forEach(visit);
  };
  visit(source);
  for (const { pos } of comments) {
    if (!words.some((word) => word.pos <= pos && pos < word.end)) {
      found.add(`${name}:${source.getLineAndCharacterOfPosition(pos).line + 1}`);
    }
  }
}
if (found.size) {
  console.error(["comments are not allowed:", ...found].join("\n  "));
  process.exitCode = 1;
}
