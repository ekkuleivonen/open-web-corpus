import type { syntaxTree } from "@codemirror/language";

type Tree = ReturnType<typeof syntaxTree>;

export type SqlPiece = { from: number; to: number; kind: "called" | "table" };

const NAMES = new Set(["Identifier", "QuotedIdentifier", "CompositeIdentifier"]);
const SKIPPED = new Set(["LineComment", "BlockComment", "(", ")"]);
const ENDS_TABLES = new Set(["where", "group", "having", "order", "limit", "offset", "window", "union", "except", "intersect", "select"]);
const NEVER_CALLED = new Set([
  "all", "and", "any", "as", "between", "by", "distinct", "else", "except", "exists", "filter", "from", "having", "ilike", "in",
  "intersect", "is", "join", "lateral", "like", "limit", "not", "offset", "on", "or", "over", "select", "some", "then", "union",
  "using", "values", "when", "where", "with",
]);

export function sqlPieces(tree: Tree, textOf: (from: number, to: number) => string): SqlPiece[] {
  const pieces: SqlPiece[] = [];

  function read(parent: Tree["topNode"]) {
    const nodes: Tree["topNode"][] = [];
    for (let node = parent.firstChild; node; node = node.nextSibling) if (!SKIPPED.has(node.name)) nodes.push(node);
    const words = nodes.map((node) => (node.name === "Keyword" ? textOf(node.from, node.to).toLowerCase() : ""));
    const readsTables = parent.name !== "Parens" || words[0] === "select" || words[0] === "with";
    let inTables = false;
    let tableNext = false;

    nodes.forEach((node, index) => {
      const called = nodes[index + 1]?.name === "Parens";
      if (node.name === "Parens") {
        read(node);
        tableNext = false;
      } else if (called && !["as", "with"].includes(words[index - 1]) && (words[index] ? !NEVER_CALLED.has(words[index]) : NAMES.has(node.name) || node.name === "Type")) {
        pieces.push({ from: node.from, to: node.to, kind: "called" });
        tableNext = false;
      } else if (tableNext && NAMES.has(node.name)) {
        pieces.push({ from: node.from, to: node.to, kind: "table" });
        tableNext = false;
      } else if ((words[index] === "from" && words[index - 1] !== "distinct") || words[index] === "join") {
        inTables = tableNext = readsTables;
      } else if (ENDS_TABLES.has(words[index])) {
        inTables = tableNext = false;
      } else if (inTables && node.name === "Punctuation" && textOf(node.from, node.to) === ",") {
        tableNext = true;
      }
    });
  }

  for (let statement = tree.topNode.firstChild; statement; statement = statement.nextSibling) read(statement);
  return pieces.sort((a, b) => a.from - b.from);
}
