import { marked } from "marked";
import type { AgentSqlItem, AgentTab } from "@/features/agent/state";
import type { SqlRun } from "@/app/research-state";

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

export function failedTarget(
  editorSql: string,
  run: SqlRun,
  ranSelection: SqlFixTarget | null,
): SqlFixTarget | null {
  if (run.status !== "failed" || run.sql === undefined) return null;
  if (ranSelection?.sql === run.sql && ranSelection.editorSql === editorSql) return ranSelection;
  return run.sql === editorSql ? { editorSql, from: 0, sql: editorSql } : null;
}

function withoutEnd(sql: string): string {
  return sql.trim().replace(/[;\s]+$/, "");
}

export function readSqlFixProposal(tab: AgentTab): SqlFixProposal {
  const last = tab.items.at(-1);
  if (last?.kind !== "assistant") return { sql: null, explanation: "", check: null };
  const tokens = marked.lexer(last.text.trim(), { gfm: true });
  const block = tokens.at(-1);
  const sql: string = block?.type === "code" && block.lang?.trim().toLowerCase() === "sql" ? block.text.trim() : "";
  if (!sql) return { sql: null, explanation: last.text.trim(), check: null };
  const explanation = tokens
    .slice(0, -1)
    .map((token) => token.raw)
    .join("")
    .trim();
  const check = tab.items
    .filter(
      (item): item is AgentSqlItem =>
        item.kind === "sql" && item.status === "done" && withoutEnd(item.query) === withoutEnd(sql),
    )
    .at(-1);
  return { sql, explanation, check: check ?? null };
}

export function applySqlFix(editorSql: string, target: SqlFixTarget, sql: string): string | null {
  if (editorSql !== target.editorSql) return null;
  return editorSql.slice(0, target.from) + sql + editorSql.slice(target.from + target.sql.length);
}
