import type {
  AgentEvent,
  AgentPromptContext,
  CrawlWakeupPromptContext,
  HarnessInfo,
} from "@/features/agent/bridge";
import { formatCrawlWakeupsSummary } from "@/features/agent/crawl-watch";
import { parseVisualizeOutput, type VisualCoverage, type VisualDefinition } from "@/features/agent/visual-spec";
import { following } from "@/features/crawls/history";
import type { CrawlStatus, Value } from "@/lib/control";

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

export type ViewContextChip = {
  id: string;
  kind: "view";
  label: string;
  name: string;
  sql: string;
  description?: string | null;
};

export type AgentContextChip = BrowseContextChip | SqlContextChip | ViewContextChip;

export type AgentToolStatus = "running" | "done" | "cancelled" | "error";

export type AgentUserItem = {
  id: string;
  kind: "user";
  text: string;
  contexts: AgentContextChip[];
  startedAt?: number;
  endedAt?: number | null;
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
  status: AgentToolStatus;
  startedAt?: number;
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
  status: AgentToolStatus;
  detail?: string | null;
};

export type CrawlApprovalDecision = "pending" | "approving" | "approved" | "declining" | "declined" | "expired";

export type CrawlWatchState = "watching" | "off" | "triggered" | "none";

export type AgentCrawlApprovalItem = {
  id: string;
  kind: "crawl-approval";
  requestId: string;
  sessionId?: string | null;
  toolName: string;
  pattern: string;
  from: string | null;
  limit: number | null;
  decision: CrawlApprovalDecision;
  error?: string | null;
};

export type AgentViewApprovalItem = {
  id: string;
  kind: "view-approval";
  requestId: string;
  sessionId?: string | null;
  toolName: string;
  action: "save" | "delete";
  name: string;
  sql?: string | null;
  description?: string | null;
  columnDescriptions?: Record<string, string> | null;
  replace?: boolean;
  cascade: boolean;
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
  state: "starting" | "accepted" | "finished" | "failed" | "gone" | "statusLost";
  watch: CrawlWatchState;
  message?: string | null;
  captured?: number | null;
  capped?: boolean | null;
};

export type AgentCrawlWakeupItem = {
  id: string;
  kind: "crawl-wakeup";
  crawlKeys: string[];
  summary: string;
  startedAt?: number;
  endedAt?: number | null;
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

export type AgentTimelineItem =
  | AgentUserItem
  | AgentAssistantItem
  | AgentSqlItem
  | AgentToolItem
  | AgentCrawlApprovalItem
  | AgentViewApprovalItem
  | AgentCrawlStatusItem
  | AgentCrawlWakeupItem
  | AgentVisualItem;

export type AgentQueuedPrompt = {
  id: string;
  text: string;
  contexts: AgentContextChip[];
  crawlWakeup?: {
    crawlKey: string;
    summary: string;
    context: CrawlWakeupPromptContext;
  };
};

export type AgentSubmittedDraft = {
  text: string;
  contexts: AgentContextChip[];
};

export type AgentBannerError = {
  message: string;
  raw?: string;
};

export type AgentTurnOutcome = "completed" | "cancelled" | "error";

export type AgentSessionStatus = "idle" | "starting" | "ready" | "streaming" | "closed" | "error";

export type SelectedModel = {
  model: string | null;
  modelName: string | null;
  level: string | null;
};

export const DEFAULT_MODEL: SelectedModel = { model: null, modelName: null, level: null };

export type AgentTab = {
  id: string;
  kind: "agent";
  fromStartPage: boolean;
  draft: string;
  contexts: AgentContextChip[];
  harnessId: string | null;
  harnessDisplayName: string | null;
  model: SelectedModel | null;
  modelNotice: string | null;
  sessionId: string | null;
  sessionStatus: AgentSessionStatus;
  statusMessage: string | null;
  items: AgentTimelineItem[];
  queuedPrompts: AgentQueuedPrompt[];
  lastSubmittedDraft: AgentSubmittedDraft | null;
  bannerError: AgentBannerError | null;
  activeTurnStartedAt: number | null;
  turnHadOutput: boolean;
  lastTurnOutcome: AgentTurnOutcome | null;
  unreadWakeup: boolean;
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

export type OutputCrawlEntry = {
  itemId: string;
  crawlKey: string | null;
  pattern: string;
  limit: number | null;
  state: AgentCrawlStatusItem["state"];
  watch: CrawlWatchState;
  captured?: number | null;
  capped?: boolean | null;
  message?: string | null;
};

export type AgentOutputs = {
  crawls: OutputCrawlEntry[];
  visuals: OutputVisualEntry[];
  sqls: OutputSqlEntry[];
};

export const LAST_HARNESS_STORAGE_KEY = "owc:agent:last-harness";

function storageArea(): Storage | null {
  try {
    if (typeof window === "undefined") return null;
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

export function loadLastHarnessId(): string | null {
  try {
    const stored = storageArea()?.getItem(LAST_HARNESS_STORAGE_KEY);
    return stored && stored.trim().length > 0 ? stored.trim() : null;
  } catch {
    return null;
  }
}

export function saveLastHarnessId(harnessId: string | null): void {
  if (!harnessId || harnessId.trim().length === 0) return;
  try {
    storageArea()?.setItem(LAST_HARNESS_STORAGE_KEY, harnessId.trim());
  } catch {
  }
}

const LAST_MODELS_STORAGE_KEY = "owc:agent:last-models";

function loadModels(): Record<string, SelectedModel> {
  try {
    const stored: unknown = JSON.parse(storageArea()?.getItem(LAST_MODELS_STORAGE_KEY) ?? "{}");
    return stored && typeof stored === "object" ? (stored as Record<string, SelectedModel>) : {};
  } catch {
    return {};
  }
}

export function loadModel(harnessId: string | null): SelectedModel {
  const stored = harnessId ? loadModels()[harnessId] : null;
  const text = (value: unknown) => (typeof value === "string" && value ? value : null);
  return {
    model: text(stored?.model),
    modelName: text(stored?.modelName),
    level: text(stored?.level),
  };
}

export function saveModel(harnessId: string, selected: SelectedModel): void {
  try {
    storageArea()?.setItem(LAST_MODELS_STORAGE_KEY, JSON.stringify({ ...loadModels(), [harnessId]: selected }));
  } catch {
  }
}

export function chooseHarness(harnesses: readonly HarnessInfo[], preferredId: string | null): HarnessInfo | null {
  const available = harnesses.filter((item) => item.available);
  const remembered = preferredId ?? loadLastHarnessId();
  return available.find((item) => item.id === remembered) ?? available[0] ?? null;
}

function compactText(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function shortUrlLabel(url: string, title?: string | null): string {
  const trimmedTitle = title?.trim();
  if (trimmedTitle) return compactText(trimmedTitle);
  try {
    const parsed = new URL(url);
    const path = parsed.pathname === "/" ? "" : parsed.pathname;
    return compactText(`${parsed.host}${path}`);
  } catch {
    return compactText(url);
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

export function buildViewContextChip(input: {
  name: string;
  sql: string;
  description?: string | null;
}): ViewContextChip {
  const cleanName = input.name.trim().replace(/^views\./, "");
  return {
    id: `view:${cleanName}`,
    kind: "view",
    label: `views.${cleanName}`,
    name: cleanName,
    sql: input.sql.trim(),
    description: input.description ?? null,
  };
}

export function toPromptContexts(contexts: readonly AgentContextChip[]): AgentPromptContext[] {
  return contexts.map((chip) => {
    if (chip.kind === "browse") {
      return {
        kind: "browse",
        url: chip.url,
        site: chip.site,
        title: chip.title ?? null,
        captureId: chip.captureId ?? null,
        observedAt: chip.observedAt ?? null,
        row: chip.row ? { table: chip.row.table, fields: { ...chip.row.fields } } : null,
      };
    }
    if (chip.kind === "view") {
      return {
        kind: "view",
        name: chip.name,
        sql: chip.sql,
        description: chip.description ?? null,
      };
    }
    return {
      kind: "sql",
      sql: chip.sql,
      summary: chip.summary ?? null,
      error: chip.error ?? null,
    };
  });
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
    model: null,
    modelNotice: null,
    sessionId: null,
    sessionStatus: "idle",
    statusMessage: null,
    items: [],
    queuedPrompts: [],
    lastSubmittedDraft: null,
    bannerError: null,
    activeTurnStartedAt: null,
    turnHadOutput: false,
    lastTurnOutcome: null,
    unreadWakeup: false,
    nextSqlNumber: 1,
    nextVisualNumber: 1,
    nextItemSeq: 1,
  };
}

export function isBlankAgentStartPage(tab: AgentTab): boolean {
  return tab.fromStartPage && tab.items.length === 0 && tab.contexts.length === 0;
}

export function hasPendingApproval(tab: AgentTab): boolean {
  return tab.items.some(
    (item) => (item.kind === "crawl-approval" || item.kind === "view-approval") && item.decision === "pending",
  );
}

export function hasWatchedCrawl(tab: AgentTab): boolean {
  return tab.items.some(
    (item) => item.kind === "crawl-status" && item.state === "accepted" && item.watch === "watching",
  );
}

export function isLatestTurnCrawlWakeup(tab: AgentTab): boolean {
  for (let index = tab.items.length - 1; index >= 0; index -= 1) {
    const kind = tab.items[index].kind;
    if (kind === "crawl-wakeup") return true;
    if (kind === "user") return false;
  }
  return false;
}

export function agentTabTitle(tab: AgentTab): string {
  if (isBlankAgentStartPage(tab)) {
    return "New tab";
  }
  const firstUser = tab.items.find((item): item is AgentUserItem => item.kind === "user");
  if (firstUser && firstUser.text.trim().length > 0) {
    return `Agent · ${compactText(firstUser.text)}`;
  }
  if (tab.contexts.length > 0) {
    return `Agent · ${compactText(tab.contexts[0].label)}`;
  }
  return "Agent";
}

export function addAgentContext(tab: AgentTab, context: AgentContextChip): AgentTab {
  const index = tab.contexts.findIndex((existing) => existing.id === context.id);
  if (index >= 0) {
    if (JSON.stringify(tab.contexts[index]) === JSON.stringify(context)) return tab;
    const next = [...tab.contexts];
    next[index] = context;
    return { ...tab, contexts: next };
  }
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

function expirePendingApprovals(items: readonly AgentTimelineItem[]): AgentTimelineItem[] {
  let changed = false;
  const next = items.map((item) => {
    if (
      (item.kind === "crawl-approval" || item.kind === "view-approval") &&
      (item.decision === "pending" || item.decision === "approving" || item.decision === "declining")
    ) {
      changed = true;
      return { ...item, decision: "expired" as const, error: null };
    }
    return item;
  });
  return changed ? next : [...items];
}

export function expireAgentPendingApprovals(tab: AgentTab): AgentTab {
  const items = expirePendingApprovals(tab.items);
  return items === tab.items ? tab : { ...tab, items };
}

function cancelRunningTools(items: readonly AgentTimelineItem[]): AgentTimelineItem[] {
  let changed = false;
  const next = items.map((item) => {
    if ((item.kind === "sql" || item.kind === "tool") && item.status === "running") {
      changed = true;
      return { ...item, status: "cancelled" as const };
    }
    if (
      (item.kind === "crawl-approval" || item.kind === "view-approval") &&
      (item.decision === "pending" || item.decision === "approving" || item.decision === "declining")
    ) {
      changed = true;
      return { ...item, decision: "expired" as const, error: null };
    }
    return item;
  });
  return changed ? next : [...items];
}

function stampLatestUserTurnEnded(items: readonly AgentTimelineItem[], endedAt: number): AgentTimelineItem[] {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === "user" || item.kind === "crawl-wakeup") {
      if (item.endedAt !== null && item.endedAt !== undefined) return [...items];
      const next = [...items];
      next[index] = { ...item, endedAt };
      return next;
    }
  }
  return [...items];
}

function mergeContextChips(
  existing: readonly AgentContextChip[],
  incoming: readonly AgentContextChip[],
): AgentContextChip[] {
  if (incoming.length === 0) return [...existing];
  const seen = new Set(existing.map((chip) => chip.id));
  const merged = [...existing];
  for (const chip of incoming) {
    if (!seen.has(chip.id)) {
      seen.add(chip.id);
      merged.push(chip);
    }
  }
  return merged;
}

export function isCancelledStopReason(stopReason: string | null | undefined): boolean {
  const lower = (stopReason ?? "").trim().toLowerCase();
  return lower === "cancelled" || lower === "canceled" || lower.includes("cancel");
}

export function formatBannerError(raw: string): AgentBannerError {
  const trimmed = raw.trim() || "Something went wrong.";
  const lines = trimmed
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  if (lines.length > 1) {
    const first = lines[0];
    const message = first.length > 160 ? `${first.slice(0, 157).trimEnd()}…` : first;
    return { message, raw: trimmed };
  }
  if (trimmed.length > 160) {
    return { message: `${trimmed.slice(0, 157).trimEnd()}…`, raw: trimmed };
  }
  return { message: trimmed };
}

export function startAgentTurn(
  tab: AgentTab,
  text: string,
  contexts: AgentContextChip[],
  startingSession: boolean,
  now = Date.now(),
): AgentTab {
  const seq = tab.nextItemSeq;
  const userItem: AgentUserItem = {
    id: `agent-user-${tab.id}-${seq}`,
    kind: "user",
    text,
    contexts: [...contexts],
    startedAt: now,
    endedAt: null,
  };
  return {
    ...tab,
    fromStartPage: false,
    draft: "",
    contexts: [],
    sessionStatus: startingSession ? "starting" : "streaming",
    statusMessage: startingSession ? "Starting AI harness…" : null,
    items: [...expirePendingApprovals(finishStreamingAssistant(tab.items)), userItem],
    lastSubmittedDraft: { text, contexts: [...contexts] },
    bannerError: null,
    modelNotice: null,
    activeTurnStartedAt: now,
    turnHadOutput: false,
    lastTurnOutcome: null,
    nextItemSeq: seq + 1,
  };
}

export function enqueueAgentPrompt(
  tab: AgentTab,
  text: string,
  contexts: readonly AgentContextChip[],
): AgentTab {
  const trimmed = text.trim();
  if (!trimmed) return tab;
  const seq = tab.nextItemSeq;
  return {
    ...tab,
    draft: "",
    contexts: [],
    queuedPrompts: [
      ...tab.queuedPrompts,
      {
        id: `agent-queue-${tab.id}-${seq}`,
        text: trimmed,
        contexts: [...contexts],
      },
    ],
    nextItemSeq: seq + 1,
  };
}

export function removeQueuedPrompt(tab: AgentTab, queueId: string): AgentTab {
  const next = tab.queuedPrompts.filter((entry) => entry.id !== queueId);
  if (next.length === tab.queuedPrompts.length) return tab;
  return { ...tab, queuedPrompts: next };
}

export function editQueuedPrompt(tab: AgentTab, queueId: string): AgentTab {
  const entry = tab.queuedPrompts.find((item) => item.id === queueId);
  if (!entry) return tab;
  return {
    ...tab,
    draft: entry.text,
    contexts: mergeContextChips(tab.contexts, entry.contexts),
    queuedPrompts: tab.queuedPrompts.filter((item) => item.id !== queueId),
  };
}

export function enqueueAgentCrawlWakeup(
  tab: AgentTab,
  crawlKey: string,
  summary: string,
  context: CrawlWakeupPromptContext,
): AgentTab {
  const triggered = tab.items.some(
    (item) => item.kind === "crawl-status" && item.crawlKey === crawlKey && item.watch === "triggered",
  );
  if (!triggered) return tab;
  const seq = tab.nextItemSeq;
  return {
    ...tab,
    queuedPrompts: [
      ...tab.queuedPrompts.filter((entry) => entry.crawlWakeup?.crawlKey !== crawlKey),
      {
        id: `agent-queue-${tab.id}-${seq}`,
        text: "",
        contexts: [],
        crawlWakeup: { crawlKey, summary, context },
      },
    ],
    nextItemSeq: seq + 1,
  };
}

export function nextQueuedTurn(tab: AgentTab): AgentQueuedPrompt[] {
  if (tab.sessionStatus !== "ready") return [];
  const crawlsRunning = hasWatchedCrawl(tab);
  const next = tab.queuedPrompts.find((entry) =>
    entry.crawlWakeup ? !crawlsRunning : tab.lastTurnOutcome === "completed",
  );
  if (!next) return [];
  return next.crawlWakeup ? tab.queuedPrompts.filter((entry) => entry.crawlWakeup) : [next];
}

export function startQueuedAgentTurn(
  tab: AgentTab,
  queueIds: readonly string[],
  startingSession: boolean,
  now = Date.now(),
): AgentTab {
  const entries = tab.queuedPrompts.filter((item) => queueIds.includes(item.id));
  const entry = entries[0];
  if (!entry) return tab;
  const wakeups = entries.flatMap((item) => item.crawlWakeup ?? []);
  const seq = tab.nextItemSeq;
  const turnItem: AgentUserItem | AgentCrawlWakeupItem = entry.crawlWakeup
    ? {
        id: `agent-wakeup-${tab.id}-${seq}`,
        kind: "crawl-wakeup",
        crawlKeys: wakeups.map((wakeup) => wakeup.crawlKey),
        summary:
          wakeups.length === 1
            ? entry.crawlWakeup.summary
            : formatCrawlWakeupsSummary(wakeups.map((wakeup) => wakeup.context)),
        startedAt: now,
        endedAt: null,
      }
    : {
        id: `agent-user-${tab.id}-${seq}`,
        kind: "user",
        text: entry.text,
        contexts: [...entry.contexts],
        startedAt: now,
        endedAt: null,
      };
  return {
    ...tab,
    fromStartPage: false,
    sessionStatus: startingSession ? "starting" : "streaming",
    statusMessage: startingSession ? "Starting AI harness…" : null,
    items: [...expirePendingApprovals(finishStreamingAssistant(tab.items)), turnItem],
    queuedPrompts: tab.queuedPrompts.filter((item) => !queueIds.includes(item.id)),
    lastSubmittedDraft: entry.crawlWakeup ? null : { text: entry.text, contexts: [...entry.contexts] },
    bannerError: null,
    activeTurnStartedAt: now,
    turnHadOutput: false,
    lastTurnOutcome: null,
    nextItemSeq: seq + 1,
  };
}

export function toggleAgentCrawlWatch(tab: AgentTab, itemId: string): AgentTab {
  let changed = false;
  const items = tab.items.map((item) => {
    if (item.kind !== "crawl-status" || item.id !== itemId) return item;
    if (item.state !== "accepted" || !item.crawlKey) return item;
    if (item.watch === "none") return item;
    changed = true;
    return { ...item, watch: item.watch === "watching" ? ("off" as const) : ("watching" as const) };
  });
  return changed ? { ...tab, items } : tab;
}

export function settleAgentCrawl(
  tab: AgentTab,
  itemId: string,
  captured: number | null,
  capped: boolean,
  stalled: boolean,
  message?: string,
  unavailable?: "gone" | "statusLost",
): AgentTab {
  let changed = false;
  const items = tab.items.map((item) => {
    if (item.kind !== "crawl-status" || item.id !== itemId) return item;
    if (item.state !== "accepted") return item;
    changed = true;
    return {
      ...item,
      message: message ?? item.message,
      state: stalled ? item.state : unavailable ?? ("finished" as const),
      captured,
      capped,
      watch: item.watch === "watching" ? ("triggered" as const) : ("none" as const),
    };
  });
  return changed ? { ...tab, items } : tab;
}

export function cancelAgentTurnState(tab: AgentTab): AgentTab {
  const items = cancelRunningTools(tab.items);
  if (tab.sessionStatus === "starting" && tab.sessionId === null) {
    return {
      ...tab,
      sessionStatus: "idle",
      statusMessage: null,
      activeTurnStartedAt: null,
      lastTurnOutcome: "cancelled",
      items,
    };
  }
  return {
    ...tab,
    items,
  };
}

export function dismissAgentBannerError(tab: AgentTab): AgentTab {
  if (tab.bannerError === null) return tab;
  return { ...tab, bannerError: null };
}

export function applyAgentError(tab: AgentTab, message: string, now = Date.now()): AgentTab {
  const baseItems = expirePendingApprovals(finishStreamingAssistant(tab.items));
  const shouldRecover = !tab.turnHadOutput && tab.lastSubmittedDraft !== null;
  let items = baseItems;
  let draft = tab.draft;
  let contexts = tab.contexts;

  if (shouldRecover && tab.lastSubmittedDraft) {
    if (items.length > 0 && items[items.length - 1].kind === "user") {
      items = items.slice(0, -1);
    }
    draft = tab.draft.trim().length > 0 ? tab.draft : tab.lastSubmittedDraft.text;
    contexts = mergeContextChips(tab.contexts, tab.lastSubmittedDraft.contexts);
  } else {
    items = stampLatestUserTurnEnded(baseItems, now);
  }

  return {
    ...tab,
    draft,
    contexts,
    sessionStatus: tab.sessionStatus === "closed" ? "closed" : tab.sessionId ? "ready" : "error",
    statusMessage: null,
    items,
    bannerError: formatBannerError(message),
    lastSubmittedDraft: null,
    activeTurnStartedAt: null,
    turnHadOutput: false,
    lastTurnOutcome: "error",
  };
}

export function updateAgentPermissionState(
  tab: AgentTab,
  requestId: string,
  decision: CrawlApprovalDecision,
  error?: string | null,
  sessionId?: string | null,
): AgentTab {
  let changed = false;
  const items = tab.items.map((item) => {
    if ((item.kind !== "crawl-approval" && item.kind !== "view-approval") || item.requestId !== requestId) {
      return item;
    }
    if (item.decision === "expired") {
      return item;
    }
    if (sessionId !== undefined && (item.sessionId ?? null) !== sessionId) {
      return item;
    }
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

function booleanField(input: unknown, key: string): boolean {
  if (!isRecord(input)) return false;
  return input[key] === true;
}

function stringMapField(input: unknown, key: string): Record<string, string> | null {
  if (!isRecord(input)) return null;
  const raw = input[key];
  if (!isRecord(raw)) return null;
  const result: Record<string, string> = {};
  let count = 0;
  for (const [entryKey, entryValue] of Object.entries(raw)) {
    const trimmedKey = entryKey.trim();
    if (!trimmedKey || typeof entryValue !== "string") continue;
    const trimmedVal = entryValue.trim();
    if (!trimmedVal) continue;
    result[trimmedKey] = trimmedVal;
    count += 1;
  }
  return count > 0 ? result : null;
}

function normalizeToolStatus(status: string | null | undefined): AgentToolStatus {
  const lower = (status ?? "").toLowerCase();
  if (lower === "completed" || lower === "complete" || lower === "done") return "done";
  if (lower === "cancelled" || lower === "canceled") return "cancelled";
  if (lower === "failed" || lower === "error") return "error";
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

export function isSaveViewTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "save_view";
}

export function isDeleteViewTool(name: string | null | undefined): boolean {
  const short = shortToolName(name);
  return short === "delete_view";
}

export function isViewMutationTool(name: string | null | undefined): boolean {
  return isSaveViewTool(name) || isDeleteViewTool(name);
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

function settledCrawlKeys(statusOutput: string | null | undefined): Set<string> {
  const crawls = parseJsonObject(statusOutput)?.crawls;
  const keys = new Set<string>();
  if (!Array.isArray(crawls)) return keys;
  for (const crawl of crawls) {
    if (!isRecord(crawl) || typeof crawl.key !== "string" || typeof crawl.captures !== "number") continue;
    if (!following(crawl as unknown as CrawlStatus)) keys.add(crawl.key);
  }
  return keys;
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
      uncertain: value.complete === false || missing > 0 || awaiting > 0 || answered < expected,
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
      coverage.complete === false ||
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

function latestViewApproval(items: readonly AgentTimelineItem[]): AgentViewApprovalItem | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === "view-approval") return item;
  }
  return null;
}

function viewToolTargetLabel(
  rawInput: unknown,
  outputText: string | null | undefined,
  fallbackName?: string | null,
): string {
  const fromInput = stringField(rawInput, "name");
  if (fromInput) {
    return `views.${fromInput.replace(/^views\./, "")}`;
  }
  const parsed = parseJsonObject(outputText);
  if (parsed) {
    const qualified = stringField(parsed, "qualified_name");
    if (qualified) return qualified;
    const fromOutput = stringField(parsed, "name");
    if (fromOutput) return `views.${fromOutput.replace(/^views\./, "")}`;
    if (Array.isArray(parsed.qualified_names)) {
      const names = parsed.qualified_names.filter((entry): entry is string => typeof entry === "string" && entry.length > 0);
      if (names.length > 0) return names.join(", ");
    }
  }
  if (fallbackName && fallbackName.trim().length > 0) {
    return `views.${fallbackName.trim().replace(/^views\./, "")}`;
  }
  return "view";
}

function viewToolSummary(
  toolName: string | null | undefined,
  rawInput: unknown,
  status: AgentToolStatus,
  outputText?: string | null,
  fallbackName?: string | null,
): string {
  const target = viewToolTargetLabel(rawInput, outputText, fallbackName);
  if (isDeleteViewTool(toolName)) {
    const cascade = booleanField(rawInput, "cascade");
    if (status === "done") return `Deleted ${target}`;
    if (status === "cancelled") return `Cancelled deleting ${target}`;
    if (status === "error") return `Could not delete ${target}`;
    return cascade ? `Deleting ${target} (cascade)…` : `Deleting ${target}…`;
  }
  if (status === "done") return `Saved ${target}`;
  if (status === "cancelled") return `Cancelled saving ${target}`;
  if (status === "error") return `Could not save ${target}`;
  return `Saving ${target}…`;
}

function statusToolSummary(rawInput: unknown, done: boolean): string {
  const crawl = stringField(rawInput, "crawl");
  if (crawl) return done ? `Checked crawl ${crawl}` : `Checking crawl ${crawl}…`;
  return done ? "Checked network status" : "Checking network status…";
}

export function applyAgentEvent(tab: AgentTab, event: AgentEvent, now = Date.now()): AgentTab {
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
    case "choiceUnavailable": {
      const wanted = tab.model?.modelName ?? "That reasoning level";
      return {
        ...tab,
        model: DEFAULT_MODEL,
        modelNotice: `${wanted} isn’t available any more, so this chat uses the default.`,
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
          turnHadOutput: true,
          lastSubmittedDraft: null,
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
        turnHadOutput: true,
        lastSubmittedDraft: null,
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "toolCall": {
      const items = finishStreamingAssistant(tab.items);
      const name = event.name ?? "";
      if (isCrawlTool(name)) {
        return { ...tab, sessionStatus: "streaming", turnHadOutput: true, lastSubmittedDraft: null, items };
      }
      if (isSqlTool(name)) {
        if (items.some((item) => item.kind === "sql" && item.toolCallId === event.id)) {
          return { ...tab, sessionStatus: "streaming", turnHadOutput: true, lastSubmittedDraft: null, items };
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
          startedAt: now,
        });
        return {
          ...tab,
          sessionStatus: "streaming",
          turnHadOutput: true,
          lastSubmittedDraft: null,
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
          return { ...tab, sessionStatus: "streaming", turnHadOutput: true, lastSubmittedDraft: null, items };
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
          turnHadOutput: true,
          lastSubmittedDraft: null,
          items,
          nextItemSeq: seq + 1,
        };
      }
      if (items.some((item) => item.kind === "tool" && item.toolCallId === event.id)) {
        return { ...tab, sessionStatus: "streaming", turnHadOutput: true, lastSubmittedDraft: null, items };
      }
      const seq = tab.nextItemSeq;
      const summary = isStatusTool(name)
        ? statusToolSummary(event.rawInput, false)
        : isViewMutationTool(name)
          ? viewToolSummary(name, event.rawInput, "running", null, latestViewApproval(items)?.name)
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
        turnHadOutput: true,
        lastSubmittedDraft: null,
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
            error: status === "error" ? (event.outputText ?? "SQL query failed.") : null,
          };
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
        }
        const sqlNumber = tab.nextSqlNumber;
        items.push({
          id: `agent-sql-${tab.id}-${sqlNumber}`,
          kind: "sql",
          toolCallId: event.id,
          sqlNumber,
          query: queryFromInput ?? "",
          status,
          startedAt: status === "running" ? now : undefined,
          totalRows: parsed && typeof parsed.total_rows === "number" ? parsed.total_rows : null,
          returnedRows: parsed && typeof parsed.returned_rows === "number" ? parsed.returned_rows : null,
          elapsedMs: parsed && typeof parsed.elapsed_ms === "number" ? parsed.elapsed_ms : null,
          coverage: cov.summary,
          indexingUncertain: cov.uncertain,
          error: status === "error" ? (event.outputText ?? "SQL query failed.") : null,
        });
        return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items, nextSqlNumber: sqlNumber + 1 };
      }

      if (isVisualizeTool(effectiveName) || (existing?.kind === "tool" && existing.toolName === "visualize")) {
        if (status === "done") {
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
              turnHadOutput: true,
              lastSubmittedDraft: null,
              items,
              nextVisualNumber:
                existing?.kind === "visual" ? tab.nextVisualNumber : tab.nextVisualNumber + 1,
            };
          }
          if (existingIndex >= 0 && existing?.kind === "tool") {
            items[existingIndex] = {
              ...existing,
              status: "error",
              summary: "Could not build visualisation",
              detail: event.outputText ?? "Invalid visualisation output.",
            };
            return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
          }
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
        }
        if ((status === "error" || status === "cancelled") && existingIndex >= 0 && existing?.kind === "tool") {
          items[existingIndex] = {
            ...existing,
            status,
            summary: status === "cancelled" ? "Visualisation cancelled" : "Visualisation failed",
            detail: status === "cancelled" ? null : (event.outputText ?? "Visualisation failed."),
          };
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
        }
        return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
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

        if (status === "cancelled") {
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
        }

        if (status === "error") {
          if (approval && approval.decision === "declined") {
            return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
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
            watch: "none",
            message: event.outputText ?? "Crawl failed.",
          };
          if (existingIndex >= 0) {
            items[existingIndex] = nextItem;
            return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
          }
          items.push(nextItem);
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items, nextItemSeq: tab.nextItemSeq + 1 };
        }

        if (status === "done") {
          const parsed = parseJsonObject(event.outputText);
          if (!parsed) {
            if (approval && approval.decision === "declined") {
              return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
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
              watch: "none",
              message: event.outputText ?? "Crawl did not return a status.",
            };
            if (existingIndex >= 0) {
              items[existingIndex] = nextItem;
              return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
            }
            items.push(nextItem);
            return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items, nextItemSeq: tab.nextItemSeq + 1 };
          }

          const crawlState = parsed.state === "finished" ? "finished" : "accepted";
          const crawlKey = stringField(parsed, "crawl");
          if (existing?.kind === "crawl-status" && crawlKey && existing.crawlKey === crawlKey) return tab;
          const watch: CrawlWatchState =
            crawlState === "accepted" && crawlKey
              ? existing?.kind === "crawl-status" && existing.watch !== "none"
                ? existing.watch
                : "watching"
              : "none";
          const nextItem: AgentCrawlStatusItem = {
            id: existing?.id ?? `agent-crawl-${tab.id}-${tab.nextItemSeq}`,
            kind: "crawl-status",
            toolCallId: event.id,
            pattern: stringField(parsed, "pattern") ?? pattern,
            from,
            limit,
            crawlKey,
            state: crawlState,
            watch,
            message: stringField(parsed, "message"),
            capped: typeof parsed.capped === "boolean" ? parsed.capped : null,
          };
          if (existingIndex >= 0) {
            items[existingIndex] = nextItem;
            return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
          }
          items.push(nextItem);
          return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items, nextItemSeq: tab.nextItemSeq + 1 };
        }

        return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
      }

      const seenCrawls =
        isStatusTool(effectiveName) && status === "done" ? settledCrawlKeys(event.outputText) : new Set<string>();
      const queuedPrompts = tab.queuedPrompts.filter(
        (entry) => !entry.crawlWakeup || !seenCrawls.has(entry.crawlWakeup.crawlKey),
      );
      for (const [index, item] of items.entries()) {
        if (item.kind === "crawl-status" && item.crawlKey && seenCrawls.has(item.crawlKey)) {
          items[index] = { ...item, watch: "none" };
        }
      }

      if (existingIndex >= 0 && existing?.kind === "tool") {
        const nextSummary = isViewMutationTool(effectiveName)
          ? viewToolSummary(
              effectiveName,
              event.rawInput,
              status,
              event.outputText,
              latestViewApproval(items)?.name,
            )
          : isStatusTool(effectiveName) && status === "done"
            ? statusToolSummary(event.rawInput, true)
            : existing.summary;
        items[existingIndex] = {
          ...existing,
          status,
          summary: nextSummary,
          detail: event.outputText ?? existing.detail,
        };
        return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items, queuedPrompts };
      }

      const seq = tab.nextItemSeq;
      const toolName = shortToolName(effectiveName) || "tool";
      items.push({
        id: `agent-tool-${tab.id}-${seq}`,
        kind: "tool",
        toolCallId: event.id,
        toolName,
        summary: isViewMutationTool(effectiveName)
          ? viewToolSummary(
              effectiveName,
              event.rawInput,
              status,
              event.outputText,
              latestViewApproval(items)?.name,
            )
          : isStatusTool(effectiveName)
            ? statusToolSummary(event.rawInput, status === "done")
            : status === "done"
              ? `Finished ${toolName}`
              : status === "cancelled"
                ? `Cancelled ${toolName}`
                : `Running ${toolName}…`,
        status,
        detail: event.outputText ?? null,
      });
      return {
        ...tab,
        turnHadOutput: true,
        lastSubmittedDraft: null,
        items,
        queuedPrompts,
        nextItemSeq: seq + 1,
      };
    }
    case "permissionRequest": {
      const items = finishStreamingAssistant(tab.items);
      const activeSessionId = tab.sessionId ?? null;
      if (
        items.some(
          (item) =>
            (item.kind === "crawl-approval" || item.kind === "view-approval") &&
            item.requestId === event.requestId &&
            (item.sessionId ?? null) === activeSessionId,
        )
      ) {
        return { ...tab, turnHadOutput: true, lastSubmittedDraft: null, items };
      }
      const seq = tab.nextItemSeq;
      if (isViewMutationTool(event.toolName)) {
        const action = isDeleteViewTool(event.toolName) ? "delete" : "save";
        const rawName = stringField(event.rawInput, "name") ?? "";
        const name = rawName.replace(/^views\./, "");
        items.push({
          id: `agent-perm-${tab.id}-${seq}`,
          kind: "view-approval",
          requestId: event.requestId,
          sessionId: activeSessionId,
          toolName: event.toolName,
          action,
          name,
          sql: action === "save" ? stringField(event.rawInput, "sql") : null,
          description: action === "save" ? stringField(event.rawInput, "description") : null,
          columnDescriptions:
            action === "save" ? stringMapField(event.rawInput, "column_descriptions") : null,
          replace: action === "save" ? booleanField(event.rawInput, "replace") : false,
          cascade: action === "delete" ? booleanField(event.rawInput, "cascade") : false,
          decision: "pending",
        });
      } else {
        items.push({
          id: `agent-perm-${tab.id}-${seq}`,
          kind: "crawl-approval",
          requestId: event.requestId,
          sessionId: activeSessionId,
          toolName: event.toolName,
          pattern: stringField(event.rawInput, "pattern") ?? "",
          from: stringField(event.rawInput, "from"),
          limit: numberField(event.rawInput, "limit"),
          decision: "pending",
        });
      }
      return {
        ...tab,
        sessionStatus: "streaming",
        turnHadOutput: true,
        lastSubmittedDraft: null,
        items,
        nextItemSeq: seq + 1,
      };
    }
    case "turnDone": {
      const cancelled = isCancelledStopReason(event.stopReason);
      const finished = finishStreamingAssistant(tab.items);
      const withTools = cancelled ? cancelRunningTools(finished) : finished;
      const items = stampLatestUserTurnEnded(withTools, now);
      return {
        ...tab,
        sessionStatus: tab.sessionStatus === "closed" ? "closed" : "ready",
        statusMessage: null,
        items,
        activeTurnStartedAt: null,
        lastSubmittedDraft: null,
        turnHadOutput: false,
        lastTurnOutcome: cancelled ? "cancelled" : "completed",
      };
    }
    case "turnError": {
      return applyAgentError(tab, event.message, now);
    }
    case "closed": {
      const items = stampLatestUserTurnEnded(cancelRunningTools(finishStreamingAssistant(tab.items)), now);
      return {
        ...tab,
        sessionId: null,
        sessionStatus: "closed",
        queuedPrompts: tab.queuedPrompts.filter((entry) => !entry.crawlWakeup),
        statusMessage: null,
        items,
        activeTurnStartedAt: null,
        lastSubmittedDraft: null,
        turnHadOutput: false,
      };
    }
  }
}

export function collectOutputs(items: readonly AgentTimelineItem[]): AgentOutputs {
  const crawls: OutputCrawlEntry[] = [];
  const visuals: OutputVisualEntry[] = [];
  const sqls: OutputSqlEntry[] = [];

  for (const item of items) {
    if (item.kind === "crawl-status") {
      crawls.push({
        itemId: item.id,
        crawlKey: item.crawlKey,
        pattern: item.pattern,
        limit: item.limit,
        state: item.state,
        watch: item.watch,
        captured: item.captured,
        capped: item.capped,
        message: item.message,
      });
    } else if (item.kind === "visual") {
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
        preview: compactText(item.query || "SQL query"),
        status: item.status,
        totalRows: item.totalRows,
        uncertain: Boolean(item.indexingUncertain),
      });
    }
  }

  return { crawls, visuals, sqls };
}
