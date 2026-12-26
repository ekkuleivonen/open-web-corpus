import type { Selection } from "@/features/agent/bridge";
import { type AgentTab, type AgentViewApprovalItem, isSaveViewTool } from "@/features/agent/state";
import type { ViewInfo } from "@/lib/control";

export const PREVIEW_ROWS = 5;
const MAX_VIEW_SQL_BYTES = 4 * 1024;
const MARGIN = 8;
const STATUS_BAR = 24;

export type Anchor = { top: number; bottom: number; left: number };
export type Pick = { selections: Selection[]; anchor: Anchor };

export type RecordPhase =
  | { kind: "working"; queries: number }
  | { kind: "preview"; proposal: AgentViewApprovalItem }
  | { kind: "saved"; name: string }
  | { kind: "answer"; text: string }
  | { kind: "error"; message: string }
  | { kind: "noHarness" };

export function placePanel(
  anchor: Anchor | null,
  panel: { width: number; height: number },
  viewport: { width: number; height: number },
): { top: number; left: number } {
  const lastTop = Math.max(MARGIN, viewport.height - panel.height - STATUS_BAR - MARGIN);
  const lastLeft = Math.max(MARGIN, viewport.width - panel.width - MARGIN);
  if (!anchor) return { top: lastTop, left: lastLeft };
  const below = anchor.bottom + MARGIN;
  const above = anchor.top - MARGIN - panel.height;
  return {
    top: below <= lastTop ? Math.max(MARGIN, below) : above >= MARGIN ? above : lastTop,
    left: Math.min(Math.max(MARGIN, anchor.left), lastLeft),
  };
}

export function recordPhase(agent: AgentTab): RecordPhase {
  const start = agent.items.map((item) => item.kind).lastIndexOf("user");
  const turn = agent.items.slice(start + 1);
  const newest = [...turn].reverse();
  const proposals = turn.filter((item) => item.kind === "view-approval");
  const waiting = proposals.find((item) => item.decision === "pending" || item.decision === "approving");
  if (waiting) return { kind: "preview", proposal: waiting };
  const approved = proposals.filter((item) => item.decision === "approved").pop();
  const save = newest.find((item) => item.kind === "tool" && isSaveViewTool(item.toolName));
  if (save?.kind === "tool" && save.status === "done" && approved) {
    return { kind: "saved", name: approved.name };
  }
  if (agent.bannerError) return { kind: "error", message: agent.bannerError.message };
  if (agent.sessionStatus === "starting" || agent.sessionStatus === "streaming") {
    return { kind: "working", queries: turn.filter((item) => item.kind === "sql").length };
  }
  if (start < 0) return agent.draft.trim() ? { kind: "noHarness" } : { kind: "working", queries: 0 };
  const answer = newest.find((item) => item.kind === "assistant");
  if (answer?.kind === "assistant") return { kind: "answer", text: answer.text };
  return { kind: "error", message: "The AI harness stopped without an answer." };
}

export function recordPrompt(view: string | null, comment: string): string {
  const task = view
    ? `Add what I highlighted to the existing fleet view views.${view}.`
    : "Find the record I highlighted and make a new fleet view of such records.";
  const wanted = comment.trim();
  return wanted ? `${task}\n\nWhat I want: ${wanted}` : task;
}

function wrapped(sql: string): string {
  return `(\n${sql.trim().replace(/;+\s*$/, "")}\n) AS record`;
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
