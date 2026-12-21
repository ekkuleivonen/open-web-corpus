import type { AgentEvent } from "@/features/agent/bridge";
import { parseVisualizeOutput, type VisualCoverage, type VisualDefinition } from "@/features/agent/visual-spec";
import type { Value } from "@/lib/control";

export type RowTableKind = "dom" | "json" | "csv";

export type BrowseContextChip = {
  id: string;
  kind: "browse";
  label: string;
  url: string;
  site: string;
  title?: string | null;
  captureId?: string | null;
  observedAt?: string | null;
  row?: {
    table: RowTableKind;
    fields: Record<string, string>;
  };
};

export type SqlContextChip = {
  id: string;
  kind: "sql";
  label: string;
  sql: string;
  summary?: string | null;
  error?: string | null;
};

export type AgentContextChip = BrowseContextChip | SqlContextChip;

export type AgentUserItem = {
  id: string;
  kind: "user";
  text: string;
  contexts: AgentContextChip[];
};

export type AgentAssistantItem = {
  id: string;
  kind: "assistant";
  text: string;
  streaming: boolean;
};

export type AgentSqlItem = {
  id: string;
  kind: "sql";
  toolCallId: string;
  sqlNumber: number;
  query: string;
  status: "running" | "completed" | "failed";
  totalRows?: number | null;
  returnedRows?: number | null;
  coverage?: string | null;
  indexingUncertain?: boolean;
  elapsedMs?: number | null;
  error?: string | null;
};

export type AgentToolItem = {
  id: string;
  kind: "tool";
  toolCallId: string;
  toolName: string;
  summary: string;
  status: "running" | "completed" | "failed";
  detail?: string | null;
};

export type CrawlApprovalDecision = "pending" | "approving" | "approved" | "declining" | "declined";

export type AgentCrawlApprovalItem = {
  id: string;
  kind: "crawl-approval";
  requestId: string;
  toolName: string;
  pattern: string;
  from: string | null;
  limit: number | null;
  decision: CrawlApprovalDecision;
  error?: string | null;
};

export type AgentCrawlStatusItem = {
  id: string;
  kind: "crawl-status";
  toolCallId: string;
  pattern: string;
  from: string | null;
  limit: number | null;
  crawlKey: string | null;
  state: "starting" | "accepted" | "finished" | "failed";
  message?: string | null;
  captured?: number | null;
  capped?: boolean | null;
};

export type VisualResolvedSummary = {
  rows: number;
  coverage: string;
  uncertain: boolean;
};

export type AgentVisualItem = {
  id: string;
  kind: "visual";
  toolCallId: string;
  visualNumber: number;
  sqlNumber?: number;
  visual: VisualDefinition;
  resolvedSummary?: VisualResolvedSummary;
};

export type AgentErrorItem = {
  id: string;
  kind: "error";
  message: string;
};

export type AgentTimelineItem =
  | AgentUserItem
  | AgentAssistantItem
  | AgentSqlItem
  | AgentToolItem
  | AgentCrawlApprovalItem
  | AgentCrawlStatusItem
  | AgentVisualItem
  | AgentErrorItem;

export type AgentSessionStatus = "idle" | "starting" | "ready" | "streaming" | "closed" | "error";

export type AgentTab = {
  id: string;
  kind: "agent";
  fromStartPage: boolean;
  draft: string;
  contexts: AgentContextChip[];
  harnessId: string | null;
  harnessDisplayName: string | null;
  sessionId: string | null;
  sessionStatus: AgentSessionStatus;
  statusMessage: string | null;
  items: AgentTimelineItem[];
  nextSqlNumber: number;
  nextVisualNumber: number;
  nextItemSeq: number;
};

export type OutputVisualEntry = {
  itemId: string;
  visualNumber: number;
  title: string;
  kind: VisualDefinition["kind"];
  sql: string;
  sqlNumber?: number;
  rows: number;
  coverage?: string;
  uncertain: boolean;
};

export type OutputSqlEntry = {
  itemId: string;
  sqlNumber: number;
  query: string;
  preview: string;
  status: AgentSqlItem["status"];
  totalRows?: number | null;
  uncertain: boolean;
};

export type AgentOutputs = {
  visuals: OutputVisualEntry[];
  sqls: OutputSqlEntry[];
};

function truncate(text: string, maxChars: number): string {
  const compact = text.replace(/\s+/g, " ").trim();
  if (compact.length <= maxChars) return compact;
  return `${compact.slice(0, maxChars - 1).trimEnd()}…`;
}

function shortUrlLabel(url: string, title?: string | null): string {
  const trimmedTitle = title?.trim();
  if (trimmedTitle) return truncate(trimmedTitle, 32);
  try {
    const parsed = new URL(url);
    const path = parsed.pathname === "/" ? "" : parsed.pathname;
    return truncate(`${parsed.host}${path}`, 32);
  } catch {
    return truncate(url, 32);
  }
}

function extractTableName(sql: string): string | null {
  const match = /\bfrom\s+["'`]?([a-zA-Z_][a-zA-Z0-9_]*)["'`]?/i.exec(sql);
  return match ? match[1] : null;
}

export function buildBrowseContextChip(input: {
  url: string;
  site: string;
  title?: string | null;
  captureId?: string | null;
  observedAt?: string | null;
}): BrowseContextChip {
  return {
    id: `browse:${input.url}:${input.captureId ?? "latest"}`,
    kind: "browse",
    label: shortUrlLabel(input.url, input.title),
    url: input.url,
    site: input.site,
    title: input.title ?? null,
    captureId: input.captureId ?? null,
    observedAt: input.observedAt ?? null,
  };
}

export function buildRowContextChip(input: {
  url: string;
  site: string;
  title?: string | null;
  captureId: string;
  observedAt: string;
  table: RowTableKind;
  columns: readonly string[];
  values: readonly (Value | undefined)[];
}): BrowseContextChip {
  const fields: Record<string, string> = {};
  for (let index = 0; index < input.columns.length; index += 1) {
    const raw = input.values[index];
    if (raw === null || raw === undefined) continue;
    const formatted = typeof raw === "object" ? JSON.stringify(raw) : String(raw);
    if (formatted.length === 0) continue;
    fields[input.columns[index]] = formatted.length > 400 ? `${formatted.slice(0, 399)}…` : formatted;
  }
  const indexVal = input.values[0];
  const rowTag = typeof indexVal === "number" ? `${input.table} #${indexVal}` : `${input.table} row`;
  return {
    id: `row:${input.url}:${input.captureId}:${input.table}:${String(indexVal ?? "selected")}`,
    kind: "browse",
    label: `${rowTag} · ${shortUrlLabel(input.url, input.title)}`,
    url: input.url,
    site: input.site,
    title: input.title ?? null,
    captureId: input.captureId,
    observedAt: input.observedAt,
    row: {
      table: input.table,
      fields,
    },
  };
}

export function buildSqlContextChip(input: {
  sql: string;
  summary?: string | null;
  error?: string | null;
  idSuffix?: string;
}): SqlContextChip {
  const table = extractTableName(input.sql);
  const compact = input.sql.trim();
  return {
    id: `sql:${input.idSuffix ?? compact.slice(0, 80)}`,
    kind: "sql",
    label: table ? `SQL · ${table}` : "SQL query",
    sql: compact,
    summary: input.summary ?? null,
    error: input.error ?? null,
  };
}

export function formatPromptWithContexts(prompt: string, contexts: readonly AgentContextChip[]): string {
  const trimmed = prompt.trim();
  if (contexts.length === 0) return trimmed;

  const lines: string[] = ["Context attached by the user:"];
  for (const chip of contexts) {
    if (chip.kind === "browse") {
      const meta: string[] = [`site: ${chip.site}`];
      if (chip.captureId) meta.push(`capture: ${chip.captureId}`);
      if (chip.observedAt) meta.push(`observed: ${chip.observedAt}`);
      lines.push(`- Browse page: ${chip.url} (${meta.join(", ")})`);
      if (chip.row) {
        const pairs = Object.entries(chip.row.fields)
          .map(([key, value]) => `${key}=${value}`)
          .join(", ");
        lines.push(`  Selected ${chip.row.table} row: ${pairs || "(empty)"}`);
      }
    } else {
      lines.push("- SQL query:");
      for (const sqlLine of chip.sql.split("\n")) {
        lines.push(`  ${sqlLine}`);
      }
      if (chip.error) {
        lines.push(`  Error: ${chip.error}`);
      } else if (chip.summary) {
        lines.push(`  Result: ${chip.summary}`);
      }
    }
  }

  lines.push("");
  lines.push(trimmed);
  return lines.join("\n");
}

export function createAgentTab(
  id: string,
  options?: {
    fromStartPage?: boolean;
    contexts?: AgentContextChip[];
    draft?: string;
  },
): AgentTab {
  return {
    id,
    kind: "agent",
    fromStartPage: options?.fromStartPage ?? false,
    draft: options?.draft ?? "",
    contexts: options?.contexts ? [...options.contexts] : [],
    harnessId: null,
    harnessDisplayName: null,
    sessionId: null,
    sessionStatus: "idle",
    statusMessage: null,
    items: [],
    nextSqlNumber: 1,
    nextVisualNumber: 1,
    nextItemSeq: 1,
  };
}

export function isBlankAgentStartPage(tab: AgentTab): boolean {
  return tab.fromStartPage && tab.items.length === 0 && tab.contexts.length === 0;
}

export function canConvertAgentFromStartPage(tab: AgentTab): boolean {
  return (
    tab.fromStartPage &&
    tab.items.length === 0 &&
    tab.contexts.length === 0 &&
    tab.sessionId === null &&
    tab.sessionStatus === "idle"
  );
}

export function hasPendingApproval(tab: AgentTab): boolean {
  return tab.items.some((item) => item.kind === "crawl-approval" && item.decision === "pending");
}

export function agentTabTitle(tab: AgentTab): string {
  if (isBlankAgentStartPage(tab)) {
    return "New tab";
  }
  const firstUser = tab.items.find((item): item is AgentUserItem => item.kind === "user");
  if (firstUser && firstUser.text.trim().length > 0) {
    return `Agent · ${truncate(firstUser.text, 32)}`;
  }
  if (tab.contexts.length > 0) {
    return `Agent · ${truncate(tab.contexts[0].label, 32)}`;
  }
  return "Agent";
}

export function addAgentContext(tab: AgentTab, context: AgentContextChip): AgentTab {
  if (tab.contexts.some((existing) => existing.id === context.id)) return tab;
  return { ...tab, contexts: [...tab.contexts, context] };
}

export function removeAgentContext(tab: AgentTab, contextId: string): AgentTab {
  const next = tab.contexts.filter((chip) => chip.id !== contextId);
  if (next.length === tab.contexts.length) return tab;
  return { ...tab, contexts: next };
}

function finishStreamingAssistant(items: readonly AgentTimelineItem[]): AgentTimelineItem[] {
  let changed = false;
  const next = items.map((item) => {
    if (item.kind === "assistant" && item.streaming) {
      changed = true;
      return { ...item, streaming: false };
    }
    return item;
  });
  return changed ? next : [...items];
}

export function startAgentTurn(
  tab: AgentTab,
  text: string,
  contexts: AgentContextChip[],
  startingSession: boolean,
): AgentTab {
  const seq = tab.nextItemSeq;
  const userItem: AgentUserItem = {
    id: `agent-user-${tab.id}-${seq}`,
    kind: "user",
    text,
    contexts: [...contexts],
  };
  return {
    ...tab,
    fromStartPage: false,
    draft: "",
    contexts: [],
    sessionStatus: startingSession ? "starting" : "streaming",
    statusMessage: startingSession ? "Starting AI harness…" : null,
    items: [...finishStreamingAssistant(tab.items), userItem],
    nextItemSeq: seq + 1,
  };
}

export function updateAgentPermissionState(
  tab: AgentTab,
  requestId: string,
  decision: CrawlApprovalDecision,
  error?: string | null,
): AgentTab {
  let changed = false;
  const items = tab.items.map((item) => {
    if (item.kind !== "crawl-approval" || item.requestId !== requestId) return item;
    changed = true;
    return { ...item, decision, error: error ?? null };
  });
  return changed ? { ...tab, items } : tab;
}

export function updateAgentVisualSummary(
  tab: AgentTab,
  itemId: string,
  summary: VisualResolvedSummary,
): AgentTab {
  let changed = false;
  const items = tab.items.map((item) => {
    if (item.kind !== "visual" || item.id !== itemId) return item;
    if (
      item.resolvedSummary &&
      item.resolvedSummary.rows === summary.rows &&
      item.resolvedSummary.coverage === summary.coverage &&
      item.resolvedSummary.uncertain === summary.uncertain
    ) {
      return item;
    }
    changed = true;
    return { ...item, resolvedSummary: summary };
  });
  return changed ? { ...tab, items } : tab;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function stringField(input: unknown, key: string): string | null {
  if (!isRecord(input)) return null;
  const val = input[key];
  return typeof val === "string" && val.trim().length > 0 ? val.trim() : null;
}

function numberField(input: unknown, key: string): number | null {
  if (!isRecord(input)) return null;
  const val = input[key];
  return typeof val === "number" && Number.isFinite(val) ? val : null;
}

function normalizeToolStatus(status: string | null | undefined): "running" | "completed" | "failed" {
  const lower = (status ?? "").toLowerCase();
  if (lower === "completed" || lower === "complete" || lower === "done") return "completed";
  if (lower === "failed" || lower === "error" || lower === "cancelled") return "failed";
  return "running";
}

function shortToolName(name: string | null | undefined): string {
  if (!name) return "";
  if (name.startsWith("mcp__owc__")) return name.slice("mcp__owc__".length);
  return name;
}

function isSqlTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "sql";
}

function isVisualizeTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "visualize";
}

function isCrawlTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "crawl";
}

function isStatusTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "status";
}

function parseJsonObject(text: string | null | undefined): Record<string, unknown> | null {
  if (!text) return null;
  try {
    const parsed: unknown = JSON.parse(text);
    return isRecord(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function coverageFromObject(value: unknown): { summary: string | null; uncertain: boolean } {
  if (typeof value === "string") return { summary: value, uncertain: false };
  if (!isRecord(value)) return { summary: null, uncertain: false };
  const summary = typeof value.summary === "string" ? value.summary : null;
  if (value.kind === "collection") {
    const answered = typeof value.answered === "number" ? value.answered : 0;
    const expected = typeof value.expected === "number" ? value.expected : 0;
    const awaiting = typeof value.awaiting_indexing === "number" ? value.awaiting_indexing : 0;
    const missing = Array.isArray(value.missing_sites) ? value.missing_sites.length : 0;
    return {
      summary,
      uncertain: missing > 0 || awaiting > 0 || answered < expected,
    };
  }
  return { summary, uncertain: false };
}

function visualCoverageInfo(coverage: VisualCoverage | string | undefined): {
  summary?: string;
  uncertain: boolean;
} {
  if (!coverage) return { uncertain: false };
  if (typeof coverage === "string") return { summary: coverage, uncertain: false };
  if (coverage.kind === "local") return { summary: coverage.summary, uncertain: false };
  return {
    summary: coverage.summary,
    uncertain:
      coverage.missing_sites.length > 0 ||
      coverage.awaiting_indexing > 0 ||
      coverage.answered < coverage.expected,
  };
}

function findMatchingSqlNumber(items: readonly AgentTimelineItem[], sql: string): number | undefined {
  const normalized = sql.trim();
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === "sql" && item.query.trim() === normalized) {
      return item.sqlNumber;
    }
  }
  return undefined;
}

function latestCrawlApproval(items: readonly AgentTimelineItem[]): AgentCrawlApprovalItem | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === "crawl-approval") return item;
  }
  return null;
}

function statusToolSummary(rawInput: unknown, done: boolean): string {
  const crawl = stringField(rawInput, "crawl");
  if (crawl) return done ? `Checked crawl ${crawl}` : `Checking crawl ${crawl}…`;
  return done ? "Checked network status" : "Checking network status…";
}

export function applyAgentEvent(tab: AgentTab, event: AgentEvent): AgentTab {
  switch (event.type) {
    case "ready": {
      return {
        ...tab,
        harnessDisplayName: event.displayName,
        statusMessage: null,
        sessionStatus: tab.sessionStatus === "streaming" ? "streaming" : "ready",
      };
    }
    case "statusMessage": {
      return {
        ...tab,
        statusMessage: event.text,
      };
    }
    case "textDelta": {
      if (!event.text) return tab;
      const items = [...tab.items];
      const last = items[items.length - 1];
      if (last && last.kind === "assistant" && last.streaming) {
        items[items.length - 1] = { ...last, text: last.text + event.text };
        return {
          ...tab,
          sessionStatus: "streaming",
          statusMessage: null,
          items,
        };
      }
      const seq = tab.nextItemSeq;
      items.push({
        id: `agent-assistant-${tab.id}-${seq}`,
        kind: "assistant",
        text: event.text,
        streaming: true,
      });
      return {
        ...tab,
        sessionStatus: "streaming",
        statusMessage: null,
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "toolCall": {
      const items = finishStreamingAssistant(tab.items);
      const name = event.name ?? "";
      if (isCrawlTool(name)) {
        return { ...tab, sessionStatus: "streaming", items };
      }
      if (isSqlTool(name)) {
        if (items.some((item) => item.kind === "sql" && item.toolCallId === event.id)) {
          return { ...tab, sessionStatus: "streaming", items };
        }
        const sqlNumber = tab.nextSqlNumber;
        const query = stringField(event.rawInput, "query") ?? stringField(event.rawInput, "sql") ?? "";
        items.push({
          id: `agent-sql-${tab.id}-${sqlNumber}`,
          kind: "sql",
          toolCallId: event.id,
          sqlNumber,
          query,
          status: "running",
        });
        return {
          ...tab,
          sessionStatus: "streaming",
          items,
          nextSqlNumber: sqlNumber + 1,
        };
      }
      if (isVisualizeTool(name)) {
        if (
          items.some(
            (item) => (item.kind === "tool" || item.kind === "visual") && item.toolCallId === event.id,
          )
        ) {
          return { ...tab, sessionStatus: "streaming", items };
        }
        const title = stringField(event.rawInput, "title");
        const seq = tab.nextItemSeq;
        items.push({
          id: `agent-tool-${tab.id}-${seq}`,
          kind: "tool",
          toolCallId: event.id,
          toolName: "visualize",
          summary: title ? `Building visualisation: ${title}` : "Building visualisation…",
          status: "running",
        });
        return {
          ...tab,
          sessionStatus: "streaming",
          items,
          nextItemSeq: seq + 1,
        };
      }
      if (items.some((item) => item.kind === "tool" && item.toolCallId === event.id)) {
        return { ...tab, sessionStatus: "streaming", items };
      }
      const seq = tab.nextItemSeq;
      const summary = isStatusTool(name)
        ? statusToolSummary(event.rawInput, false)
        : `Running ${shortToolName(name) || "tool"}…`;
      items.push({
        id: `agent-tool-${tab.id}-${seq}`,
        kind: "tool",
        toolCallId: event.id,
        toolName: shortToolName(name) || "tool",
        summary,
        status: "running",
      });
      return {
        ...tab,
        sessionStatus: "streaming",
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "toolCallUpdate": {
      const items = finishStreamingAssistant(tab.items);
      const status = normalizeToolStatus(event.status);
      const existingIndex = items.findIndex(
        (item) =>
          (item.kind === "sql" ||
            item.kind === "tool" ||
            item.kind === "visual" ||
            item.kind === "crawl-status") &&
          item.toolCallId === event.id,
      );
      const existing = existingIndex >= 0 ? items[existingIndex] : null;
      const effectiveName = event.name ?? (existing?.kind === "tool" ? existing.toolName : null);

      if (isSqlTool(effectiveName) || existing?.kind === "sql") {
        const parsed = parseJsonObject(event.outputText);
        const cov = parsed ? coverageFromObject(parsed.coverage) : { summary: null, uncertain: false };
        const queryFromInput = stringField(event.rawInput, "query") ?? stringField(event.rawInput, "sql");
        if (existing?.kind === "sql") {
          items[existingIndex] = {
            ...existing,
            query: queryFromInput ?? existing.query,
            status,
            totalRows: parsed && typeof parsed.total_rows === "number" ? parsed.total_rows : existing.totalRows,
            returnedRows:
              parsed && typeof parsed.returned_rows === "number" ? parsed.returned_rows : existing.returnedRows,
            elapsedMs: parsed && typeof parsed.elapsed_ms === "number" ? parsed.elapsed_ms : existing.elapsedMs,
            coverage: cov.summary ?? existing.coverage,
            indexingUncertain: parsed ? cov.uncertain : existing.indexingUncertain,
            error: status === "failed" ? (event.outputText ?? "SQL query failed.") : null,
          };
          return { ...tab, items };
        }
        const sqlNumber = tab.nextSqlNumber;
        items.push({
          id: `agent-sql-${tab.id}-${sqlNumber}`,
          kind: "sql",
          toolCallId: event.id,
          sqlNumber,
          query: queryFromInput ?? "",
          status,
          totalRows: parsed && typeof parsed.total_rows === "number" ? parsed.total_rows : null,
          returnedRows: parsed && typeof parsed.returned_rows === "number" ? parsed.returned_rows : null,
          elapsedMs: parsed && typeof parsed.elapsed_ms === "number" ? parsed.elapsed_ms : null,
          coverage: cov.summary,
          indexingUncertain: cov.uncertain,
          error: status === "failed" ? (event.outputText ?? "SQL query failed.") : null,
        });
        return { ...tab, items, nextSqlNumber: sqlNumber + 1 };
      }

      if (isVisualizeTool(effectiveName) || (existing?.kind === "tool" && existing.toolName === "visualize")) {
        if (status === "completed") {
          const visual = parseVisualizeOutput(event.outputText ?? event.rawOutput);
          if (visual) {
            const visualNumber = existing?.kind === "visual" ? existing.visualNumber : tab.nextVisualNumber;
            const visualItem: AgentVisualItem = {
              id: `agent-visual-${tab.id}-${visualNumber}`,
              kind: "visual",
              toolCallId: event.id,
              visualNumber,
              sqlNumber: findMatchingSqlNumber(items, visual.sql),
              visual,
            };
            if (existingIndex >= 0) {
              items[existingIndex] = visualItem;
            } else {
              items.push(visualItem);
            }
            return {
              ...tab,
              items,
              nextVisualNumber:
                existing?.kind === "visual" ? tab.nextVisualNumber : tab.nextVisualNumber + 1,
            };
          }
          if (existingIndex >= 0 && existing?.kind === "tool") {
            items[existingIndex] = {
              ...existing,
              status: "failed",
              summary: "Could not build visualisation",
              detail: event.outputText ?? "Invalid visualisation output.",
            };
            return { ...tab, items };
          }
          return { ...tab, items };
        }
        if (status === "failed" && existingIndex >= 0 && existing?.kind === "tool") {
          items[existingIndex] = {
            ...existing,
            status: "failed",
            summary: "Visualisation failed",
            detail: event.outputText ?? "Visualisation failed.",
          };
          return { ...tab, items };
        }
        return { ...tab, items };
      }

      if (isCrawlTool(effectiveName) || existing?.kind === "crawl-status") {
        const approval = latestCrawlApproval(items);
        const pattern =
          stringField(event.rawInput, "pattern") ??
          (existing?.kind === "crawl-status" ? existing.pattern : null) ??
          approval?.pattern ??
          "";
        const from =
          stringField(event.rawInput, "from") ??
          (existing?.kind === "crawl-status" ? existing.from : null) ??
          approval?.from ??
          null;
        const limit =
          numberField(event.rawInput, "limit") ??
          (existing?.kind === "crawl-status" ? existing.limit : null) ??
          approval?.limit ??
          null;

        if (status === "failed") {
          if (approval && approval.decision === "declined") {
            return { ...tab, items };
          }
          const nextItem: AgentCrawlStatusItem = {
            id: existing?.id ?? `agent-crawl-${tab.id}-${tab.nextItemSeq}`,
            kind: "crawl-status",
            toolCallId: event.id,
            pattern,
            from,
            limit,
            crawlKey: null,
            state: "failed",
            message: event.outputText ?? "Crawl failed.",
          };
          if (existingIndex >= 0) {
            items[existingIndex] = nextItem;
            return { ...tab, items };
          }
          items.push(nextItem);
          return { ...tab, items, nextItemSeq: tab.nextItemSeq + 1 };
        }

        if (status === "completed") {
          const parsed = parseJsonObject(event.outputText);
          if (!parsed) {
            if (approval && approval.decision === "declined") {
              return { ...tab, items };
            }
            const nextItem: AgentCrawlStatusItem = {
              id: existing?.id ?? `agent-crawl-${tab.id}-${tab.nextItemSeq}`,
              kind: "crawl-status",
              toolCallId: event.id,
              pattern,
              from,
              limit,
              crawlKey: null,
              state: "failed",
              message: event.outputText ?? "Crawl did not return a status.",
            };
            if (existingIndex >= 0) {
              items[existingIndex] = nextItem;
              return { ...tab, items };
            }
            items.push(nextItem);
            return { ...tab, items, nextItemSeq: tab.nextItemSeq + 1 };
          }

          const crawlState = parsed.state === "finished" ? "finished" : "accepted";
          const nextItem: AgentCrawlStatusItem = {
            id: existing?.id ?? `agent-crawl-${tab.id}-${tab.nextItemSeq}`,
            kind: "crawl-status",
            toolCallId: event.id,
            pattern: stringField(parsed, "pattern") ?? pattern,
            from,
            limit,
            crawlKey: stringField(parsed, "crawl"),
            state: crawlState,
            message: stringField(parsed, "message"),
            captured: numberField(parsed, "captured"),
            capped: typeof parsed.capped === "boolean" ? parsed.capped : null,
          };
          if (existingIndex >= 0) {
            items[existingIndex] = nextItem;
            return { ...tab, items };
          }
          items.push(nextItem);
          return { ...tab, items, nextItemSeq: tab.nextItemSeq + 1 };
        }

        return { ...tab, items };
      }

      if (existingIndex >= 0 && existing?.kind === "tool") {
        const nextSummary =
          isStatusTool(effectiveName) && status === "completed"
            ? statusToolSummary(event.rawInput, true)
            : existing.summary;
        items[existingIndex] = {
          ...existing,
          status,
          summary: nextSummary,
          detail: event.outputText ?? existing.detail,
        };
        return { ...tab, items };
      }

      const seq = tab.nextItemSeq;
      const toolName = shortToolName(effectiveName) || "tool";
      items.push({
        id: `agent-tool-${tab.id}-${seq}`,
        kind: "tool",
        toolCallId: event.id,
        toolName,
        summary: isStatusTool(effectiveName)
          ? statusToolSummary(event.rawInput, status === "completed")
          : status === "completed"
            ? `Finished ${toolName}`
            : `Running ${toolName}…`,
        status,
        detail: event.outputText ?? null,
      });
      return { ...tab, items, nextItemSeq: seq + 1 };
    }
    case "permissionRequest": {
      const items = finishStreamingAssistant(tab.items);
      if (items.some((item) => item.kind === "crawl-approval" && item.requestId === event.requestId)) {
        return { ...tab, items };
      }
      const seq = tab.nextItemSeq;
      items.push({
        id: `agent-perm-${tab.id}-${seq}`,
        kind: "crawl-approval",
        requestId: event.requestId,
        toolName: event.toolName,
        pattern: stringField(event.rawInput, "pattern") ?? "",
        from: stringField(event.rawInput, "from"),
        limit: numberField(event.rawInput, "limit"),
        decision: "pending",
      });
      return {
        ...tab,
        sessionStatus: "streaming",
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "turnDone": {
      return {
        ...tab,
        sessionStatus: tab.sessionStatus === "closed" ? "closed" : "ready",
        statusMessage: null,
        items: finishStreamingAssistant(tab.items),
      };
    }
    case "turnError": {
      const seq = tab.nextItemSeq;
      const items = finishStreamingAssistant(tab.items);
      items.push({
        id: `agent-err-${tab.id}-${seq}`,
        kind: "error",
        message: event.message,
      });
      return {
        ...tab,
        sessionStatus: tab.sessionStatus === "closed" ? "closed" : "ready",
        statusMessage: null,
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "closed": {
      return {
        ...tab,
        sessionId: null,
        sessionStatus: "closed",
        statusMessage: null,
        items: finishStreamingAssistant(tab.items),
      };
    }
  }
}

export function collectOutputs(items: readonly AgentTimelineItem[]): AgentOutputs {
  const visuals: OutputVisualEntry[] = [];
  const sqls: OutputSqlEntry[] = [];

  for (const item of items) {
    if (item.kind === "visual") {
      const fallbackCov = visualCoverageInfo(item.visual.coverage);
      visuals.push({
        itemId: item.id,
        visualNumber: item.visualNumber,
        title: item.visual.title,
        kind: item.visual.kind,
        sql: item.visual.sql,
        sqlNumber: item.sqlNumber,
        rows: item.resolvedSummary?.rows ?? item.visual.total_rows,
        coverage: item.resolvedSummary?.coverage ?? fallbackCov.summary,
        uncertain: item.resolvedSummary?.uncertain ?? fallbackCov.uncertain,
      });
    } else if (item.kind === "sql") {
      sqls.push({
        itemId: item.id,
        sqlNumber: item.sqlNumber,
        query: item.query,
        preview: truncate(item.query || "SQL query", 64),
        status: item.status,
        totalRows: item.totalRows,
        uncertain: Boolean(item.indexingUncertain),
      });
    }
  }

  return { visuals, sqls };
}
