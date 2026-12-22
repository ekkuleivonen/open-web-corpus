import type { AgentEvent } from "@/features/agent/bridge";
import {
  type AgentContextChip,
  type AgentTab,
  type CrawlApprovalDecision,
  type VisualResolvedSummary,
  addAgentContext,
  agentTabTitle,
  applyAgentError,
  applyAgentEvent,
  canConvertAgentFromStartPage,
  cancelAgentTurnState,
  createAgentTab,
  dismissAgentBannerError,
  editQueuedPrompt,
  enqueueAgentCrawlWakeup,
  enqueueAgentPrompt,
  expireAgentPendingApprovals,
  isBlankAgentStartPage,
  isLatestTurnCrawlWakeup,
  removeAgentContext,
  removeQueuedPrompt,
  settleAgentCrawl,
  startAgentCrawlWakeupTurn,
  startAgentTurn,
  startQueuedAgentTurn,
  toggleAgentCrawlWatch,
  updateAgentPermissionState,
  updateAgentVisualSummary,
} from "@/features/agent/state";
import {
  EMPTY_HISTORY,
  type HistoryState,
  type PageTab,
  canBack,
  canForward,
  currentEntry,
  displayTitle,
  goBack as stepBack,
  goForward as stepForward,
  pushHistory,
  setHistoryTab,
} from "@/features/browse/history";
import { starterQueries } from "@/features/query/sql-templates";
import type { OmniboxHit, OmniboxReply, QueryResult } from "@/lib/control";
import { formatSql } from "@/lib/sql";

export type UtilityView = "crawls" | "peer" | "logs" | "network" | "views";

export type BrowseHistory = HistoryState;

export type BrowseView =
  | { kind: "landing" }
  | { kind: "fetching"; input: string; url: string; phase: "requesting" | "waiting"; startedAt: number }
  | {
      kind: "error";
      input: string;
      message: string;
      title?: string;
      url?: string;
      autoFetch?: boolean;
    }
  | { kind: "results"; input: string; reply: OmniboxReply }
  | {
      kind: "uncaptured";
      input: string;
      url: string;
      reply: OmniboxReply | null;
      networkDetail: string | null;
      fetchRequested?: boolean;
    }
  | { kind: "page"; input: string; reply: OmniboxReply; hit: OmniboxHit };

export type SqlTabRun =
  | { status: "idle" }
  | { status: "running"; id: number; startedAt: number }
  | { status: "done"; id: number; result: QueryResult }
  | { status: "failed"; id: number; message: string };

export type BrowseRollback = {
  history: BrowseHistory;
  tab: PageTab;
  draft: string;
  view: BrowseView;
};

export type BrowseTab = {
  id: string;
  kind: "browse";
  history: BrowseHistory;
  draft: string;
  tab: PageTab;
  loading: boolean;
  error: string | null;
  view: BrowseView;
  pending?: BrowseRollback;
};

export type SqlTab = {
  id: string;
  kind: "sql";
  sql: string;
  run: SqlTabRun;
  inspectorOpen: boolean;
  fromStartPage?: boolean;
  prefilled?: boolean;
};

export type UtilityTab = {
  id: string;
  kind: "utility";
  view: UtilityView;
};

export type { AgentContextChip, AgentTab };
export { createAgentTab, isBlankAgentStartPage };

export type WorkspaceTab = BrowseTab | SqlTab | AgentTab | UtilityTab;

export type WorkspaceTabsState = {
  tabs: WorkspaceTab[];
  activeId: string;
};

export type WorkspaceTabsAction =
  | { type: "select"; id: string }
  | { type: "open-browse"; id: string; initialInput?: string }
  | { type: "open-sql"; id: string; sql?: string }
  | {
      type: "open-agent";
      id: string;
      contexts?: AgentContextChip[];
      fromStartPage?: boolean;
      draft?: string;
    }
  | { type: "convert-blank-to-sql"; id: string; sql?: string }
  | { type: "convert-blank-to-agent"; id: string }
  | { type: "convert-sql-to-blank-browse"; id: string }
  | { type: "convert-sql-to-agent"; id: string }
  | { type: "convert-agent-to-blank-browse"; id: string }
  | { type: "convert-agent-to-sql"; id: string }
  | { type: "open-utility"; id: string; view: UtilityView }
  | { type: "focus-or-open-browse"; id: string }
  | { type: "focus-or-open-sql"; id: string }
  | { type: "focus-or-open-agent"; id: string }
  | { type: "close"; id: string; replacementId: string }
  | { type: "browse-set-draft"; id: string; draft: string }
  | { type: "browse-start-submit"; id: string; input: string }
  | { type: "browse-start-loading"; id: string }
  | {
      type: "browse-start-fetch";
      id: string;
      input: string;
      url: string;
      phase: "requesting" | "waiting";
      startedAt: number;
    }
  | { type: "browse-resolve"; id: string; view: BrowseView; draft?: string }
  | { type: "browse-cancel"; id: string }
  | { type: "browse-select-page-tab"; id: string; tab: PageTab }
  | { type: "browse-go-back"; id: string }
  | { type: "browse-go-forward"; id: string }
  | { type: "browse-go-home"; id: string }
  | { type: "sql-set-text"; id: string; sql: string }
  | { type: "sql-set-run"; id: string; run: SqlTabRun }
  | { type: "sql-toggle-inspector"; id: string }
  | { type: "agent-set-draft"; id: string; draft: string }
  | { type: "agent-set-harness"; id: string; harnessId: string | null }
  | { type: "agent-add-context"; id: string; context: AgentContextChip }
  | { type: "agent-remove-context"; id: string; contextId: string }
  | {
      type: "agent-start-turn";
      id: string;
      text: string;
      contexts: AgentContextChip[];
      startingSession: boolean;
    }
  | {
      type: "agent-enqueue-prompt";
      id: string;
      text: string;
      contexts: AgentContextChip[];
    }
  | { type: "agent-remove-queued-prompt"; id: string; queueId: string }
  | { type: "agent-edit-queued-prompt"; id: string; queueId: string }
  | {
      type: "agent-start-queued-turn";
      id: string;
      queueId: string;
      startingSession: boolean;
    }
  | { type: "agent-cancel-turn"; id: string }
  | { type: "agent-dismiss-error"; id: string }
  | { type: "agent-session-started"; id: string; sessionId: string }
  | { type: "agent-session-error"; id: string; message: string }
  | { type: "agent-event"; id: string; sessionId: string; event: AgentEvent }
  | {
      type: "agent-permission-state";
      id: string;
      requestId: string;
      sessionId?: string | null;
      decision: CrawlApprovalDecision;
      error?: string | null;
    }
  | { type: "agent-visual-resolved"; id: string; itemId: string; summary: VisualResolvedSummary }
  | { type: "agent-toggle-crawl-watch"; id: string; itemId: string }
  | { type: "agent-settle-crawl"; id: string; itemId: string; captured: number; capped: boolean }
  | {
      type: "agent-start-crawl-wakeup";
      id: string;
      crawlKey: string;
      summary: string;
      startingSession: boolean;
    }
  | {
      type: "agent-enqueue-crawl-wakeup";
      id: string;
      crawlKey: string;
      summary: string;
      text: string;
    };

export const UTILITY_LABELS: Record<UtilityView, string> = {
  crawls: "Crawls",
  peer: "My fleet",
  logs: "Logs",
  network: "Network",
  views: "Views",
};

export const DEFAULT_SQL = starterQueries[0].sql;
export const SQL_INSPECTOR_STORAGE_KEY = "owc:sql:inspector-open";

function sqlStorage(): Storage | null {
  try {
    if (typeof window === "undefined") return null;
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

export function loadSqlInspectorOpen(): boolean {
  try {
    const stored = sqlStorage()?.getItem(SQL_INSPECTOR_STORAGE_KEY);
    if (stored === "false") return false;
    return true;
  } catch {
    return true;
  }
}

export function saveSqlInspectorOpen(open: boolean): void {
  try {
    sqlStorage()?.setItem(SQL_INSPECTOR_STORAGE_KEY, open ? "true" : "false");
  } catch {
  }
}

export function tabElementId(tabId: string): string {
  return `workspace-tab-${tabId}`;
}

export function createBrowseTab(id: string, initialInput?: string): BrowseTab {
  const trimmed = initialInput?.trim() ?? "";
  if (trimmed) {
    return {
      id,
      kind: "browse",
      history: pushHistory(EMPTY_HISTORY, trimmed, "content"),
      draft: trimmed,
      tab: "content",
      loading: true,
      error: null,
      view: { kind: "landing" },
      pending: { history: EMPTY_HISTORY, tab: "content", draft: trimmed, view: { kind: "landing" } },
    };
  }
  return {
    id,
    kind: "browse",
    history: EMPTY_HISTORY,
    draft: "",
    tab: "content",
    loading: false,
    error: null,
    view: { kind: "landing" },
  };
}

export function createSqlTab(
  id: string,
  initialSql?: string,
  options?: { fromStartPage?: boolean },
): SqlTab {
  const formatted = initialSql !== undefined ? formatSql(initialSql) : undefined;
  return {
    id,
    kind: "sql",
    sql: formatted ?? DEFAULT_SQL,
    run: { status: "idle" },
    inspectorOpen: loadSqlInspectorOpen(),
    fromStartPage: options?.fromStartPage ?? false,
    prefilled: formatted !== undefined && formatted !== DEFAULT_SQL,
  };
}

export function createUtilityTab(id: string, view: UtilityView): UtilityTab {
  return {
    id,
    kind: "utility",
    view,
  };
}

export function createInitialTabsState(id = "tab-1"): WorkspaceTabsState {
  return {
    tabs: [createBrowseTab(id)],
    activeId: id,
  };
}

export function activeTab(state: WorkspaceTabsState): WorkspaceTab {
  return state.tabs.find((tab) => tab.id === state.activeId) ?? state.tabs[0];
}

export function isBlankBrowseTab(tab: WorkspaceTab): boolean {
  return tab.kind === "browse" && currentEntry(tab.history) === null && !tab.loading && tab.view.kind === "landing";
}

export function canBrowseBack(tab: WorkspaceTab): boolean {
  return tab.kind === "browse" && canBack(tab.history);
}

export function canBrowseForward(tab: WorkspaceTab): boolean {
  return tab.kind === "browse" && canForward(tab.history);
}

export function canBrowseReload(tab: WorkspaceTab): boolean {
  return tab.kind === "browse" && currentEntry(tab.history) !== null;
}

export function committedBrowseInput(tab: WorkspaceTab): string | null {
  if (tab.kind !== "browse") return null;
  const entry = currentEntry(tab.history);
  if (!entry) return null;
  if (tab.view.kind === "page") return tab.view.hit.url;
  if (tab.view.kind === "uncaptured" || tab.view.kind === "fetching") return tab.view.url;
  return entry.input;
}

function rollbackOf(tab: BrowseTab, draftWithoutPage: string): BrowseRollback {
  return (
    tab.pending ?? {
      history: tab.history,
      tab: tab.tab,
      draft: committedBrowseInput(tab) ?? draftWithoutPage,
      view: tab.view,
    }
  );
}

export function extractSqlTable(sql: string): string | null {
  const match = /\bfrom\s+["'`]?([a-zA-Z_][a-zA-Z0-9_]*(?:\s*\.\s*["'`]?[a-zA-Z_][a-zA-Z0-9_]*)?)["'`]?/i.exec(sql);
  return match ? match[1].replace(/["'`\s]/g, "") : null;
}

export function tabTitle(tab: WorkspaceTab): string {
  if (tab.kind === "utility") {
    return UTILITY_LABELS[tab.view];
  }
  if (tab.kind === "sql") {
    const table = extractSqlTable(tab.sql);
    return table ? `SQL · ${table}` : "SQL";
  }
  if (tab.kind === "agent") {
    return agentTabTitle(tab);
  }
  if (isBlankBrowseTab(tab)) {
    return "New tab";
  }
  if (tab.view.kind === "page") {
    return displayTitle(tab.view.hit.title, tab.view.hit.url);
  }
  if (tab.view.kind === "fetching") {
    return displayTitle(null, tab.view.url);
  }
  if (tab.view.kind === "results" || tab.view.kind === "uncaptured") {
    return tab.view.input;
  }
  if (tab.view.kind === "error") {
    return tab.view.input || currentEntry(tab.history)?.input || "New tab";
  }
  return currentEntry(tab.history)?.input ?? (tab.draft.trim() || "New tab");
}

function updateTab(
  state: WorkspaceTabsState,
  id: string,
  updater: (tab: WorkspaceTab) => WorkspaceTab,
): WorkspaceTabsState {
  let changed = false;
  const tabs = state.tabs.map((tab) => {
    if (tab.id !== id) return tab;
    const next = updater(tab);
    if (next !== tab) changed = true;
    return next;
  });
  return changed ? { ...state, tabs } : state;
}

function findLatestByKind<K extends WorkspaceTab["kind"]>(
  tabs: readonly WorkspaceTab[],
  kind: K,
): Extract<WorkspaceTab, { kind: K }> | undefined {
  for (let i = tabs.length - 1; i >= 0; i -= 1) {
    const tab = tabs[i];
    if (tab.kind === kind) return tab as Extract<WorkspaceTab, { kind: K }>;
  }
  return undefined;
}

export function tabsReducer(state: WorkspaceTabsState, action: WorkspaceTabsAction): WorkspaceTabsState {
  switch (action.type) {
    case "select": {
      if (!state.tabs.some((tab) => tab.id === action.id)) return state;
      const next = updateTab(state, action.id, (tab) =>
        tab.kind === "agent" && tab.unreadWakeup ? { ...tab, unreadWakeup: false } : tab,
      );
      if (next === state && state.activeId === action.id) return state;
      return { ...next, activeId: action.id };
    }
    case "open-browse": {
      const next = createBrowseTab(action.id, action.initialInput);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "open-sql": {
      const next = createSqlTab(action.id, action.sql);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "open-agent": {
      const next = createAgentTab(action.id, {
        contexts: action.contexts,
        fromStartPage: action.fromStartPage,
        draft: action.draft,
      });
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "convert-blank-to-sql": {
      return updateTab(state, action.id, (tab) => {
        if (!isBlankBrowseTab(tab)) return tab;
        return createSqlTab(tab.id, action.sql, { fromStartPage: true });
      });
    }
    case "convert-blank-to-agent": {
      return updateTab(state, action.id, (tab) => {
        if (!isBlankBrowseTab(tab)) return tab;
        return createAgentTab(tab.id, { fromStartPage: true });
      });
    }
    case "convert-sql-to-blank-browse": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "sql" || !tab.fromStartPage || tab.run.status !== "idle") return tab;
        return createBrowseTab(tab.id);
      });
    }
    case "convert-sql-to-agent": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "sql" || !tab.fromStartPage || tab.run.status !== "idle") return tab;
        return createAgentTab(tab.id, { fromStartPage: true });
      });
    }
    case "convert-agent-to-blank-browse": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent" || !canConvertAgentFromStartPage(tab)) return tab;
        return createBrowseTab(tab.id);
      });
    }
    case "convert-agent-to-sql": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent" || !canConvertAgentFromStartPage(tab)) return tab;
        return createSqlTab(tab.id, undefined, { fromStartPage: true });
      });
    }
    case "open-utility": {
      const existing = state.tabs.find((tab) => tab.kind === "utility" && tab.view === action.view);
      if (existing) {
        return state.activeId === existing.id ? state : { ...state, activeId: existing.id };
      }
      const next = createUtilityTab(action.id, action.view);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "focus-or-open-browse": {
      const current = activeTab(state);
      if (current.kind === "browse") return state;
      const latest = findLatestByKind(state.tabs, "browse");
      if (latest) return { ...state, activeId: latest.id };
      const next = createBrowseTab(action.id);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "focus-or-open-sql": {
      const current = activeTab(state);
      if (current.kind === "sql") return state;
      const latest = findLatestByKind(state.tabs, "sql");
      if (latest) return { ...state, activeId: latest.id };
      const next = createSqlTab(action.id);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "focus-or-open-agent": {
      const current = activeTab(state);
      if (current.kind === "agent") return state;
      const latest = findLatestByKind(state.tabs, "agent");
      if (latest) {
        const next = updateTab(state, latest.id, (tab) =>
          tab.kind === "agent" && tab.unreadWakeup ? { ...tab, unreadWakeup: false } : tab,
        );
        return { ...next, activeId: latest.id };
      }
      const next = createAgentTab(action.id);
      return { tabs: [...state.tabs, next], activeId: next.id };
    }
    case "close": {
      const index = state.tabs.findIndex((tab) => tab.id === action.id);
      if (index === -1) return state;
      if (state.tabs.length === 1) {
        const replacement = createBrowseTab(action.replacementId);
        return { tabs: [replacement], activeId: replacement.id };
      }
      const nextTabs = state.tabs.filter((tab) => tab.id !== action.id);
      const nextActiveId =
        state.activeId === action.id ? nextTabs[Math.min(index, nextTabs.length - 1)].id : state.activeId;
      return { tabs: nextTabs, activeId: nextActiveId };
    }
    case "browse-set-draft": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse" || tab.draft === action.draft) return tab;
        return { ...tab, draft: action.draft };
      });
    }
    case "browse-start-submit": {
      const trimmed = action.input.trim();
      if (!trimmed) return state;
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        const rollback = rollbackOf(tab, trimmed);
        return {
          ...tab,
          history: pushHistory(tab.history, trimmed, "content"),
          draft: trimmed,
          tab: "content",
          loading: true,
          error: null,
          pending: rollback,
        };
      });
    }
    case "browse-start-loading": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        const rollback = rollbackOf(tab, tab.draft);
        return { ...tab, loading: true, error: null, pending: rollback };
      });
    }
    case "browse-start-fetch": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        const rollback = rollbackOf(tab, action.url);
        const keepEditedDraft = tab.draft !== action.input && tab.draft !== action.url;
        const startedAt =
          tab.view.kind === "fetching" && tab.view.url === action.url ? tab.view.startedAt : action.startedAt;
        return {
          ...tab,
          loading: true,
          error: null,
          draft: keepEditedDraft ? tab.draft : action.url,
          view: {
            kind: "fetching",
            input: action.input,
            url: action.url,
            phase: action.phase,
            startedAt,
          },
          pending: rollback,
        };
      });
    }
    case "browse-resolve": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        return {
          ...tab,
          loading: false,
          error: action.view.kind === "error" ? action.view.message : null,
          view: action.view,
          draft: action.draft ?? tab.draft,
          pending: undefined,
        };
      });
    }
    case "browse-cancel": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse" || !tab.loading) return tab;
        const rollback = tab.pending;
        return {
          ...tab,
          history: rollback ? rollback.history : tab.history,
          tab: rollback ? rollback.tab : tab.tab,
          draft: rollback ? rollback.draft : tab.draft,
          view: rollback ? rollback.view : tab.view,
          loading: false,
          error: null,
          pending: undefined,
        };
      });
    }
    case "browse-select-page-tab": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        return {
          ...tab,
          tab: action.tab,
          history: setHistoryTab(tab.history, action.tab),
        };
      });
    }
    case "browse-go-back": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse" || !canBack(tab.history)) return tab;
        const rollback = rollbackOf(tab, tab.draft);
        const history = stepBack(tab.history);
        const entry = currentEntry(history);
        return {
          ...tab,
          history,
          draft: entry?.input ?? tab.draft,
          tab: entry?.tab ?? tab.tab,
          loading: entry !== null,
          error: null,
          pending: entry !== null ? rollback : undefined,
        };
      });
    }
    case "browse-go-forward": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse" || !canForward(tab.history)) return tab;
        const rollback = rollbackOf(tab, tab.draft);
        const history = stepForward(tab.history);
        const entry = currentEntry(history);
        return {
          ...tab,
          history,
          draft: entry?.input ?? tab.draft,
          tab: entry?.tab ?? tab.tab,
          loading: entry !== null,
          error: null,
          pending: entry !== null ? rollback : undefined,
        };
      });
    }
    case "browse-go-home": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "browse") return tab;
        return createBrowseTab(tab.id);
      });
    }
    case "sql-set-text": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "sql" || tab.sql === action.sql) return tab;
        return { ...tab, sql: action.sql };
      });
    }
    case "sql-set-run": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "sql") return tab;
        return { ...tab, run: action.run };
      });
    }
    case "sql-toggle-inspector": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "sql") return tab;
        return { ...tab, inspectorOpen: !tab.inspectorOpen };
      });
    }
    case "agent-set-draft": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent" || tab.draft === action.draft) return tab;
        return { ...tab, draft: action.draft };
      });
    }
    case "agent-set-harness": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent" || tab.harnessId === action.harnessId) return tab;
        return { ...tab, harnessId: action.harnessId };
      });
    }
    case "agent-add-context": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return addAgentContext(tab, action.context);
      });
    }
    case "agent-remove-context": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return removeAgentContext(tab, action.contextId);
      });
    }
    case "agent-start-turn": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return startAgentTurn(tab, action.text, action.contexts, action.startingSession);
      });
    }
    case "agent-enqueue-prompt": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return enqueueAgentPrompt(tab, action.text, action.contexts);
      });
    }
    case "agent-remove-queued-prompt": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return removeQueuedPrompt(tab, action.queueId);
      });
    }
    case "agent-edit-queued-prompt": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return editQueuedPrompt(tab, action.queueId);
      });
    }
    case "agent-start-queued-turn": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return startQueuedAgentTurn(tab, action.queueId, action.startingSession);
      });
    }
    case "agent-cancel-turn": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return cancelAgentTurnState(tab);
      });
    }
    case "agent-dismiss-error": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return dismissAgentBannerError(tab);
      });
    }
    case "agent-session-started": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        const cleaned = tab.sessionId !== action.sessionId ? expireAgentPendingApprovals(tab) : tab;
        return {
          ...cleaned,
          sessionId: action.sessionId,
          sessionStatus: cleaned.sessionStatus === "starting" ? "streaming" : cleaned.sessionStatus,
        };
      });
    }
    case "agent-session-error": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return applyAgentError(tab, action.message);
      });
    }
    case "agent-event": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        if (tab.sessionId !== null && tab.sessionId !== action.sessionId) return tab;
        if (tab.sessionId === null && tab.sessionStatus !== "starting") return tab;
        const withSession =
          tab.sessionId === null && action.event.type !== "closed"
            ? { ...tab, sessionId: action.sessionId }
            : tab;
        const next = applyAgentEvent(withSession, action.event);
        if (
          action.event.type === "turnDone" &&
          state.activeId !== action.id &&
          next.lastTurnOutcome === "completed" &&
          isLatestTurnCrawlWakeup(next)
        ) {
          return { ...next, unreadWakeup: true };
        }
        return next;
      });
    }
    case "agent-permission-state": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return updateAgentPermissionState(tab, action.requestId, action.decision, action.error, action.sessionId);
      });
    }
    case "agent-visual-resolved": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return updateAgentVisualSummary(tab, action.itemId, action.summary);
      });
    }
    case "agent-toggle-crawl-watch": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return toggleAgentCrawlWatch(tab, action.itemId);
      });
    }
    case "agent-settle-crawl": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return settleAgentCrawl(tab, action.itemId, action.captured, action.capped);
      });
    }
    case "agent-start-crawl-wakeup": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return startAgentCrawlWakeupTurn(tab, action.crawlKey, action.summary, action.startingSession);
      });
    }
    case "agent-enqueue-crawl-wakeup": {
      return updateTab(state, action.id, (tab) => {
        if (tab.kind !== "agent") return tab;
        return enqueueAgentCrawlWakeup(tab, action.crawlKey, action.summary, action.text);
      });
    }
  }
}
