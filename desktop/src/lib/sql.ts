export function quote(text: string) {
  return `'${text.replaceAll("'", "''")}'`;
}

export function quoteIdentifier(name: string) {
  return `"${name.replaceAll('"', '""')}"`;
}

export function formatDataType(arrowType: string) {
  if (/^(Large)?Utf8(View)?$/.test(arrowType)) return "text";
  if (/^U?Int\d+$/.test(arrowType)) return "integer";
  if (/^Float\d+$/.test(arrowType)) return "float";
  if (arrowType === "Boolean") return "boolean";
  if (arrowType.startsWith("Timestamp")) return "timestamp";
  return arrowType;
}

type SqlToken = {
  kind: "word" | "space" | "paren-open" | "paren-close" | "other";
  text: string;
  upper: string;
};

function tokenizeSql(sql: string): SqlToken[] {
  const tokens: SqlToken[] = [];
  let i = 0;
  const len = sql.length;

  while (i < len) {
    const ch = sql[i];

    if (/\s/.test(ch)) {
      const start = i;
      while (i < len && /\s/.test(sql[i])) i += 1;
      tokens.push({ kind: "space", text: sql.slice(start, i), upper: "" });
      continue;
    }

    if (ch === "'" || ch === '"') {
      const quoteChar = ch;
      const start = i;
      i += 1;
      while (i < len) {
        if (sql[i] === quoteChar) {
          if (i + 1 < len && sql[i + 1] === quoteChar) {
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        i += 1;
      }
      tokens.push({ kind: "other", text: sql.slice(start, i), upper: "" });
      continue;
    }

    if (ch === "-" && i + 1 < len && sql[i + 1] === "-") {
      const start = i;
      while (i < len && sql[i] !== "\n") i += 1;
      tokens.push({ kind: "other", text: sql.slice(start, i), upper: "" });
      continue;
    }

    if (ch === "/" && i + 1 < len && sql[i + 1] === "*") {
      const start = i;
      i += 2;
      while (i < len && !(sql[i] === "*" && i + 1 < len && sql[i + 1] === "/")) i += 1;
      if (i < len) i += 2;
      tokens.push({ kind: "other", text: sql.slice(start, i), upper: "" });
      continue;
    }

    if (ch === "(") {
      tokens.push({ kind: "paren-open", text: "(", upper: "" });
      i += 1;
      continue;
    }

    if (ch === ")") {
      tokens.push({ kind: "paren-close", text: ")", upper: "" });
      i += 1;
      continue;
    }

    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      while (i < len && /[A-Za-z0-9_$]/.test(sql[i])) i += 1;
      const text = sql.slice(start, i);
      tokens.push({ kind: "word", text, upper: text.toUpperCase() });
      continue;
    }

    tokens.push({ kind: "other", text: ch, upper: "" });
    i += 1;
  }

  return tokens;
}

export function sameSql(a: string, b: string): boolean {
  const canonical = (sql: string) => {
    const parts = tokenizeSql(sql.trim().replace(/[;\s]+$/, "")).map((token) =>
      token.kind === "space" ? " " : token.text,
    );
    return JSON.stringify(parts);
  };
  return canonical(a) === canonical(b);
}

function nextWord(tokens: readonly SqlToken[], fromIndex: number): { index: number; upper: string } | null {
  for (let i = fromIndex + 1; i < tokens.length; i += 1) {
    if (tokens[i].kind === "space") continue;
    if (tokens[i].kind === "word") return { index: i, upper: tokens[i].upper };
    return null;
  }
  return null;
}

function prevNonSpace(tokens: readonly SqlToken[], fromIndex: number): SqlToken | null {
  for (let i = fromIndex - 1; i >= 0; i -= 1) {
    if (tokens[i].kind !== "space") return tokens[i];
  }
  return null;
}

const SINGLE_CLAUSE_BREAKS = new Set(["FROM", "WHERE", "HAVING", "LIMIT", "OFFSET", "UNION", "INTERSECT", "EXCEPT"]);
const JOIN_MODIFIERS = new Set(["LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "NATURAL"]);

function splitLongWhereLine(line: string): string {
  const trimmed = line.trim();
  if (trimmed.length <= 80 || !/^WHERE\b/i.test(trimmed)) return line;
  const tokens = tokenizeSql(trimmed);
  let depth = 0;
  let inBetween = false;
  let out = "";
  let breaks = 0;

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (tok.kind === "paren-open") {
      depth += 1;
      out += tok.text;
      continue;
    }
    if (tok.kind === "paren-close") {
      depth = Math.max(0, depth - 1);
      out += tok.text;
      continue;
    }
    if (depth === 0 && tok.kind === "word") {
      if (tok.upper === "BETWEEN") {
        inBetween = true;
      } else if (tok.upper === "AND") {
        if (inBetween) {
          inBetween = false;
        } else {
          out = out.trimEnd() + "\n  " + tok.text;
          breaks += 1;
          continue;
        }
      }
    }
    out += tok.text;
  }

  return breaks > 0 ? out : line;
}

export function formatSql(sql: string): string {
  const trimmed = sql.trim();
  if (!trimmed) return "";

  if (trimmed.includes("\n")) {
    return trimmed
      .split(/\r?\n/)
      .map((line) => splitLongWhereLine(line))
      .join("\n");
  }

  const tokens = tokenizeSql(trimmed);
  let depth = 0;
  let clause: string | null = null;
  let inBetween = false;
  let out = "";

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];

    if (tok.kind === "space") {
      if (out.length > 0 && !out.endsWith("\n") && !out.endsWith(" ") && !out.endsWith("(")) {
        out += " ";
      }
      continue;
    }

    if (tok.kind === "paren-open") {
      depth += 1;
      out += "(";
      continue;
    }

    if (tok.kind === "paren-close") {
      depth = Math.max(0, depth - 1);
      out = out.trimEnd() + ")";
      continue;
    }

    if (depth === 0 && tok.kind === "word") {
      const upper = tok.upper;
      const prev = prevNonSpace(tokens, i);
      const next = nextWord(tokens, i);

      const isClauseStart =
        out.length > 0 &&
        (SINGLE_CLAUSE_BREAKS.has(upper) ||
          (upper === "SELECT" && prev?.kind === "paren-close") ||
          ((upper === "GROUP" || upper === "ORDER") && next?.upper === "BY") ||
          (upper === "JOIN" && !(prev?.kind === "word" && JOIN_MODIFIERS.has(prev.upper))) ||
          (JOIN_MODIFIERS.has(upper) &&
            (next?.upper === "JOIN" ||
              (next?.upper === "OUTER" && nextWord(tokens, next.index)?.upper === "JOIN"))));

      if (isClauseStart) {
        out = out.trimEnd() + "\n" + tok.text;
        clause = upper;
        inBetween = false;
        continue;
      }

      if (clause === "WHERE") {
        if (upper === "BETWEEN") {
          inBetween = true;
        } else if (upper === "AND") {
          if (inBetween) {
            inBetween = false;
          } else {
            out = out.trimEnd() + "\n  " + tok.text;
            continue;
          }
        }
      }
    }

    out += tok.text;
  }

  return out.trim();
}
