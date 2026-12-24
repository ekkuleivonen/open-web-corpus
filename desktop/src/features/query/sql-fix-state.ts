import { marked } from "marked";
import type { SqlFixRequest } from "@/features/agent/bridge";
import type { AgentSqlItem, AgentTab } from "@/features/agent/state";
import type { SqlRun } from "@/app/research-state";
import { sameSql } from "@/lib/sql";

export type SqlFixTarget = {
  editorSql: string;
  from: number;
  sql: string;
};

export type SqlFixProposal = {
  sql: string | null;
  explanation: string;
  check: AgentSqlItem | null;
};

export function selectedTarget(
  editorSql: string,
  selection: { text: string; from: number } | null | undefined,
): SqlFixTarget | null {
  const selected = selection?.text.trim();
  if (!selection || !selected) return null;
  return { editorSql, from: selection.from + selection.text.indexOf(selected), sql: selected };
}

export function currentTarget(editorSql: string, previous: SqlFixTarget | null): SqlFixTarget {
  return previous?.editorSql === editorSql ? previous : { editorSql, from: 0, sql: editorSql };
}

export function sqlFixRequest(target: SqlFixTarget, run: SqlRun): SqlFixRequest {
  const failed = run.status === "failed" && run.sql?.trim() === target.sql.trim();
  return failed ? { sql: target.sql, error: run.message } : { sql: target.sql };
}

export function readSqlFixProposal(tab: AgentTab): SqlFixProposal {
  const last = tab.items.at(-1);
  if (last?.kind !== "assistant") return { sql: null, explanation: "", check: null };
  const tokens = marked.lexer(last.text, { gfm: true });
  const block = tokens
    .filter((token) => token.type === "code" && token.lang?.trim().toLowerCase() === "sql")
    .at(-1);
  const explanation = tokens
    .filter((token) => token !== block)
    .map((token) => token.raw)
    .join("")
    .trim();
  const sql: string | null = block?.type === "code" ? block.text.trim() : null;
  if (!sql) return { sql: null, explanation, check: null };
  const check = tab.items
    .filter((item): item is AgentSqlItem => item.kind === "sql" && item.status === "done" && sameSql(item.query, sql))
    .at(-1);
  return { sql, explanation, check: check ?? null };
}

export function applySqlFix(editorSql: string, target: SqlFixTarget, sql: string): string | null {
  if (editorSql !== target.editorSql) return null;
  return editorSql.slice(0, target.from) + sql + editorSql.slice(target.from + target.sql.length);
}
