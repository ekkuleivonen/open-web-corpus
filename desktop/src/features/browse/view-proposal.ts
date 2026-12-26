import { type AgentTab, type SelectionsPage, buildSelectionsContextChip, buildViewContextChip } from "@/features/agent/state";
import type { Selection } from "@/features/agent/bridge";
import { readSqlFixProposal } from "@/features/query/sql-fix-state";
import type { SaveViewRequest, ViewInfo } from "@/lib/control";

export const PREVIEW_ROWS = 5;
const MAX_VIEW_SQL_BYTES = 4 * 1024;
const NAME_LINE = /^--[ \t]*([a-z][a-z0-9_]{0,63})[ \t]*\n/;

export type ViewProposal = { sql: string; name: string; description: string };

export function readViewProposal(tab: AgentTab): ViewProposal | string {
  const { sql, explanation } = readSqlFixProposal(tab);
  if (!sql) return explanation || "The AI harness gave no answer.";
  return {
    sql: sql.replace(NAME_LINE, "").trim().replace(/;+$/, ""),
    name: NAME_LINE.exec(sql)?.[1] ?? "",
    description: explanation,
  };
}

export function proposalPrompt(view: ViewInfo | null): string {
  return view
    ? `Add what I highlighted to the existing fleet view views.${view.name}.`
    : "Propose a new fleet view of the records I highlighted.";
}

export function proposalContexts(page: SelectionsPage, selections: readonly Selection[], view: ViewInfo | null) {
  const picked = buildSelectionsContextChip({ ...page, selections });
  return view ? [picked, buildViewContextChip(view)] : [picked];
}

export function saveRequest(proposal: ViewProposal, name: string, view: ViewInfo | null, columns: readonly string[]): SaveViewRequest {
  const described = (view?.columns ?? []).flatMap((column) =>
    column.description && columns.includes(column.name) ? [[column.name, column.description] as const] : [],
  );
  return {
    name: view?.name ?? name.trim(),
    sql: proposal.sql,
    description: view?.description ?? proposal.description,
    column_descriptions: Object.fromEntries(described),
    dry_run: false,
    create_only: view === null,
  };
}

function wrapped(sql: string): string {
  return `(\n${sql}\n) AS proposal`;
}

export function previewSql(sql: string): string {
  return `SELECT * FROM ${wrapped(sql)} LIMIT ${PREVIEW_ROWS}`;
}

export function previewCountSql(sql: string, columns: readonly string[]): string {
  const pages = columns.includes("url") ? "count(DISTINCT url)" : "NULL";
  return `SELECT count(*) AS total, ${pages} AS pages FROM ${wrapped(sql)}`;
}

export function lostRowsSql(name: string, sql: string, columns: readonly string[]): string {
  const list = columns.map((column) => `"${column.replace(/"/g, '""')}"`).join(", ");
  return `SELECT count(*) AS lost FROM (\nSELECT ${list} FROM views.${name}\nEXCEPT\nSELECT ${list} FROM ${wrapped(sql)}\n) AS missing`;
}

export function viewChoices(views: readonly ViewInfo[], site: string): { view: ViewInfo; blocked: string | null }[] {
  const choices = views.map((view) => ({
    view,
    blocked: view.error
      ? "broken"
      : new TextEncoder().encode(view.sql).length > MAX_VIEW_SQL_BYTES
        ? "SQL too long"
        : null,
  }));
  const here = (view: ViewInfo) => Number(view.sql.includes(site));
  return choices.sort((a, b) => here(b.view) - here(a.view) || a.view.name.localeCompare(b.view.name));
}
