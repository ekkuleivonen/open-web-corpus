import { buildViewContextChip, type ViewContextChip } from "@/features/agent/state";
import type { ViewColumn, ViewInfo } from "@/lib/control";
import { formatDataType } from "@/lib/sql";

export const VIEW_NAME_PATTERN = /^[a-z][a-z0-9_]{0,63}$/;

export function validateViewName(raw: string): string | null {
  const name = raw.trim();
  if (!name) return "Enter a view name.";
  if (name.length > 64) return "View name must be at most 64 characters.";
  if (!VIEW_NAME_PATTERN.test(name)) {
    return "Use lowercase letters, digits and underscores, starting with a letter.";
  }
  return null;
}

export function stripViewSchema(name: string): string {
  return name.trim().replace(/^views\./, "");
}

export function summaryLine(markdown: string): string {
  for (const rawLine of markdown.split(/\r?\n/)) {
    const cleaned = rawLine
      .trim()
      .replace(/^#{1,6}\s+/, "")
      .replace(/^[-*+]\s+/, "")
      .replace(/^>\s+/, "")
      .replace(/[*_`~]/g, "")
      .trim();
    if (cleaned) return cleaned;
  }
  return "";
}

export function parseRestrictDeleteError(viewName: string, errorMessage: string): string[] | null {
  const cleanName = stripViewSchema(viewName);
  const escaped = cleanName.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`cannot delete views\\.${escaped}: depended on by\\s+(.+)$`, "i").exec(
    errorMessage.trim(),
  );
  if (!match) return null;
  const names = match[1]
    .split(",")
    .map((part) => stripViewSchema(part.replace(/[.]+$/, "")))
    .filter((part) => part.length > 0);
  return [...new Set(names)];
}

export function isAlreadyExistsViewError(errorMessage: string): boolean {
  return /\balready exists\b/i.test(errorMessage);
}

export function viewPreviewSql(name: string): string {
  return `SELECT *\nFROM views.${stripViewSchema(name)}\nLIMIT 100`;
}

export function buildViewAgentContext(view: ViewInfo): ViewContextChip {
  const parts: string[] = [];
  const summary = summaryLine(view.description);
  if (summary) parts.push(summary);
  if (view.columns.length > 0) {
    const schema = view.columns
      .map((column) =>
        column.description
          ? `${column.name} (${formatDataType(column.data_type)}): ${column.description}`
          : `${column.name} (${formatDataType(column.data_type)})`,
      )
      .join("; ");
    parts.push(`Columns: ${schema}`);
  }
  if (view.error) {
    parts.push(`Broken view: ${view.error}`);
  }
  return buildViewContextChip({
    name: view.name,
    sql: view.sql,
    description: parts.length > 0 ? parts.join(" · ") : null,
  });
}

export function columnNotes(columns: ViewColumn[]): Record<string, string> {
  return Object.fromEntries(columns.flatMap((column) => (column.description ? [[column.name, column.description]] : [])));
}
