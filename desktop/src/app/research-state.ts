import type { AgentEvent, CrawlWakeupPromptContext } from "@/features/agent/bridge";
import {
  type AgentContextChip,
  type AgentTab,
  type AgentTask,
  type CrawlApprovalDecision,
  type SelectedModel,
  type VisualResolvedSummary,
  addAgentContext,
  applyAgentError,
  applyAgentEvent,
  cancelAgentTurnState,
  createAgentTab,
  dismissAgentBannerError,
  editQueuedPrompt,
  enqueueAgentCrawlWakeup,
  enqueueAgentPrompt,
  expireAgentPendingApprovals,
  hasPendingApproval,
  hasWatchedCrawl,
  isLatestTurnCrawlWakeup,
  removeAgentContext,
  removeQueuedPrompt,
  settleAgentCrawl,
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

export type ResearchView = "browse" | "sql" | "agent";
export type OperationalView = "crawls" | "logs" | "network" | "views";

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

export type SqlRun =
  | { status: "idle" }
  | { status: "running"; id: number; startedAt: number }
  | { status: "done"; id: number; result: QueryResult; sql?: string }
  | { status: "failed"; id: number; message: string; sql?: string };

export type BrowseRollback = {
  history: BrowseHistory;
  tab: PageTab;
  draft: string;
  view: BrowseView;
};

export type BrowseState = {
  history: BrowseHistory;
  draft: string;
  tab: PageTab;
  loading: boolean;
  error: string | null;
  view: BrowseView;
  pending?: BrowseRollback;
};

export type SqlState = {
  sql: string;
  history: string[];
  run: SqlRun;
  prefilled: boolean;
  view?: string;
};

export type Research = {
  id: string;
  view: ResearchView;
  browse: BrowseState;
  sql: SqlState;
  agent: AgentTab;
  name?: string;
};

export type ResearchWorkspaceState = {
  researches: Research[];
  activeResearchId: string;
  operationalView: OperationalView | null;
};

export type { AgentContextChip, AgentTab };
export { createAgentTab };

export type ResearchAction =
  | { type: "select-research"; id: string }
  | { type: "rename-research"; id: string; name: string }
  | { type: "set-view"; id: string; view: ResearchView }
  | {
      type: "new-research";
      id: string;
      view?: ResearchView;
      initialInput?: string;
      initialSql?: string;
      contexts?: AgentContextChip[];
      draft?: string;
      task?: AgentTask;
      background?: boolean;
    }
  | { type: "close-research"; id: string; replacementId: string }
  | { type: "open-operational"; view: OperationalView }
  | { type: "close-operational" }
  | { type: "open-sql-in-research"; id: string; sql: string; view?: string }
  | { type: "restore-sql-history"; id: string; sql: string; view?: string }
  | { type: "sql-set-view"; id: string; view?: string }
  | { type: "open-agent-in-research"; id: string; contexts?: AgentContextChip[]; draft?: string }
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
  | { type: "sql-set-text"; id: string; sql: string }
  | { type: "sql-set-run"; id: string; run: SqlRun }
  | { type: "agent-set-draft"; id: string; draft: string }
  | { type: "agent-set-harness"; id: string; harnessId: string | null }
  | { type: "agent-set-model"; id: string; harnessId: string | null; model: SelectedModel }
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
      queueIds: string[];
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
  | { type: "agent-settle-crawl"; id: string; itemId: string; captured: number | null; capped: boolean; stalled: boolean; message?: string; unavailable?: "gone" | "statusLost" }
  | {
      type: "agent-enqueue-crawl-wakeup";
      id: string;
      crawlKey: string;
      summary: string;
      context: CrawlWakeupPromptContext;
    };

export const DEFAULT_SQL = starterQueries[0].sql;
export const SIDEBAR_PINNED_STORAGE_KEY = "owc:sidebar:pinned";
const MAX_SQL_HISTORY = 20;

function safeStorage(): Storage | null {
  try {
    if (typeof window === "undefined") return null;
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

export function loadSidebarPinned(): boolean {
  try {
    return safeStorage()?.getItem(SIDEBAR_PINNED_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

export function saveSidebarPinned(pinned: boolean): void {
  try {
    safeStorage()?.setItem(SIDEBAR_PINNED_STORAGE_KEY, pinned ? "true" : "false");
  } catch {
  }
}

export function researchElementId(id: string): string {
  return `research-item-${id}`;
}

export function createBrowseState(initialInput?: string): BrowseState {
  const trimmed = initialInput?.trim() ?? "";
  if (trimmed) {
    return {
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
    history: EMPTY_HISTORY,
    draft: "",
    tab: "content",
    loading: false,
    error: null,
    view: { kind: "landing" },
  };
}

export function createSqlState(initialSql?: string): SqlState {
  const formatted = initialSql !== undefined ? formatSql(initialSql) : undefined;
  return {
    sql: formatted ?? DEFAULT_SQL,
    history: [],
    run: { status: "idle" },
    prefilled: formatted !== undefined && formatted !== DEFAULT_SQL,
  };
}

export function createResearch(
  id: string,
  options?: {
    view?: ResearchView;
    initialInput?: string;
    initialSql?: string;
    contexts?: AgentContextChip[];
    draft?: string;
    task?: AgentTask;
  },
): Research {
  const view: ResearchView =
    options?.view ??
    (options?.initialSql !== undefined
      ? "sql"
      : options?.contexts?.length || options?.draft
        ? "agent"
        : "browse");
  return {
    id,
    view,
    browse: createBrowseState(options?.initialInput),
    sql: createSqlState(options?.initialSql),
    agent: createAgentTab(id, {
      contexts: options?.contexts,
      draft: options?.draft,
      task: options?.task,
    }),
  };
}

export function createInitialResearchState(id = "research-1"): ResearchWorkspaceState {
  return {
    researches: [createResearch(id)],
    activeResearchId: id,
    operationalView: null,
  };
}

export function activeResearch(state: ResearchWorkspaceState): Research {
  return state.researches.find((item) => item.id === state.activeResearchId) ?? state.researches[0];
}

export function isBlankBrowse(browse: BrowseState): boolean {
  return currentEntry(browse.history) === null && !browse.loading && browse.view.kind === "landing";
}

export function canBrowseBack(browse: BrowseState): boolean {
  return canBack(browse.history);
}

export function canBrowseForward(browse: BrowseState): boolean {
  return canForward(browse.history);
}

export function canBrowseReload(browse: BrowseState): boolean {
  return currentEntry(browse.history) !== null;
}

export function committedBrowseInput(browse: BrowseState): string | null {
  const entry = currentEntry(browse.history);
  if (!entry) return null;
  if (browse.view.kind === "page") return browse.view.hit.url;
  if (browse.view.kind === "uncaptured" || browse.view.kind === "fetching") return browse.view.url;
  return entry.input;
}

function rollbackOf(browse: BrowseState, draftWithoutPage: string): BrowseRollback {
  return (
    browse.pending ?? {
      history: browse.history,
      tab: browse.tab,
      draft: committedBrowseInput(browse) ?? draftWithoutPage,
      view: browse.view,
    }
  );
}

export function extractSqlTable(sql: string): string | null {
  const match = /\bfrom\s+["'`]?([a-zA-Z_][a-zA-Z0-9_]*(?:\s*\.\s*["'`]?[a-zA-Z_][a-zA-Z0-9_]*)?)["'`]?/i.exec(sql);
  return match ? match[1].replace(/["'`\s]/g, "") : null;
}

export function hasCustomSql(sql: SqlState): boolean {
  return sql.sql.trim() !== "" && sql.sql.trim() !== DEFAULT_SQL.trim();
}

export function pushSqlHistory(history: readonly string[], entry: string): string[] {
  const trimmed = entry.trim();
  if (!trimmed) return [...history];
  const next = [entry, ...history.filter((item) => item.trim() !== trimmed)];
  return next.slice(0, MAX_SQL_HISTORY);
}

export function browseTitle(browse: BrowseState): string | null {
  if (isBlankBrowse(browse)) return null;
  if (browse.view.kind === "page") return displayTitle(browse.view.hit.title, browse.view.hit.url);
  if (browse.view.kind === "fetching") return displayTitle(null, browse.view.url);
  if (browse.view.kind === "results" || browse.view.kind === "uncaptured") return browse.view.input;
  if (browse.view.kind === "error") return browse.view.input || currentEntry(browse.history)?.input || null;
  return currentEntry(browse.history)?.input ?? (browse.draft.trim() || null);
}

export function researchTitle(research: Research): string {
  if (research.name) return research.name;

  const firstUser = research.agent.items.find((item) => item.kind === "user");
  if (research.agent.task === "viewAuthor") {
    const contexts = firstUser?.kind === "user" ? firstUser.contexts : research.agent.contexts;
    return ["Add to view", contexts[0]?.label.replace("Highlight · ", "")].filter(Boolean).join(" · ");
  }
  if (firstUser && firstUser.kind === "user" && firstUser.text.trim().length > 0) {
    return firstUser.text.replace(/\s+/g, " ").trim();
  }

  const pageTitle = browseTitle(research.browse);
  if (pageTitle) return pageTitle;

  if (research.agent.contexts.length > 0) {
    return research.agent.contexts[0].label.replace(/\s+/g, " ").trim();
  }

  if (hasCustomSql(research.sql)) {
    const table = extractSqlTable(research.sql.sql);
    return table ? `SQL · ${table}` : "SQL";
  }

  return "New research";
}

export function researchSubtitle(research: Research): string {
  if (hasPendingApproval(research.agent)) return "Approval needed";
  if (research.agent.unreadWakeup) return "Crawl update ready";
  if (research.agent.sessionStatus === "starting" || research.agent.sessionStatus === "streaming") {
    return "Agent working";
  }
  if (hasWatchedCrawl(research.agent)) return "Watching crawl";
  if (research.sql.run.status === "running") return "SQL running";
  if (research.sql.run.status === "failed") return "SQL failed";

  const parts: string[] = [];
  if (research.view === "browse") {
    parts.push(isBlankBrowse(research.browse) ? "Start Page" : "Browse");
  } else if (research.view === "sql") {
    const table = extractSqlTable(research.sql.sql);
    parts.push(table ? `SQL · ${table}` : "SQL");
  } else {
    parts.push("Agent");
  }

  if (research.view !== "sql" && hasCustomSql(research.sql)) {
    parts.push("SQL");
  }
  if (research.view !== "agent" && research.agent.items.length > 0) {
    parts.push("Agent");
  }
  return parts.join(" · ");
}

function updateResearch(
  state: ResearchWorkspaceState,
  id: string,
  updater: (research: Research) => Research,
): ResearchWorkspaceState {
  let changed = false;
  const researches = state.researches.map((item) => {
    if (item.id !== id) return item;
    const next = updater(item);
    if (next !== item) changed = true;
    return next;
  });
  return changed ? { ...state, researches } : state;
}

export function researchReducer(state: ResearchWorkspaceState, action: ResearchAction): ResearchWorkspaceState {
  switch (action.type) {
    case "select-research": {
      if (!state.researches.some((item) => item.id === action.id)) return state;
      const next = updateResearch(state, action.id, (item) =>
        item.view === "agent" && item.agent.unreadWakeup
          ? { ...item, agent: { ...item.agent, unreadWakeup: false } }
          : item,
      );
      if (next === state && state.activeResearchId === action.id && state.operationalView === null) {
        return state;
      }
      return { ...next, activeResearchId: action.id, operationalView: null };
    }
    case "rename-research": {
      const name = action.name.replace(/\s+/g, " ").trim();
      return updateResearch(state, action.id, (item) => ({ ...item, name: name || undefined }));
    }
    case "set-view": {
      if (!state.researches.some((item) => item.id === action.id)) return state;
      const next = updateResearch(state, action.id, (item) => {
        const clearUnread = action.view === "agent" && item.agent.unreadWakeup;
        if (item.view === action.view && !clearUnread) return item;
        return {
          ...item,
          view: action.view,
          agent: clearUnread ? { ...item.agent, unreadWakeup: false } : item.agent,
        };
      });
      if (next === state && state.activeResearchId === action.id && state.operationalView === null) {
        return state;
      }
      return { ...next, activeResearchId: action.id, operationalView: null };
    }
    case "new-research": {
      const next = createResearch(action.id, {
        view: action.view,
        initialInput: action.initialInput,
        initialSql: action.initialSql,
        contexts: action.contexts,
        draft: action.draft,
        task: action.task,
      });
      return {
        researches: [...state.researches, next],
        activeResearchId: action.background ? state.activeResearchId : next.id,
        operationalView: action.background ? state.operationalView : null,
      };
    }
    case "close-research": {
      const index = state.researches.findIndex((item) => item.id === action.id);
      if (index === -1) return state;
      if (state.researches.length === 1) {
        const replacement = createResearch(action.replacementId);
        return {
          researches: [replacement],
          activeResearchId: replacement.id,
          operationalView: state.operationalView,
        };
      }
      const nextResearches = state.researches.filter((item) => item.id !== action.id);
      const nextActiveId =
        state.activeResearchId === action.id
          ? nextResearches[Math.min(index, nextResearches.length - 1)].id
          : state.activeResearchId;
      return {
        researches: nextResearches,
        activeResearchId: nextActiveId,
        operationalView: state.operationalView,
      };
    }
    case "open-operational": {
      if (state.operationalView === action.view) return state;
      return { ...state, operationalView: action.view };
    }
    case "close-operational": {
      if (state.operationalView === null) return state;
      const current = activeResearch(state);
      const next = updateResearch(state, current.id, (item) =>
        item.view === "agent" && item.agent.unreadWakeup
          ? { ...item, agent: { ...item.agent, unreadWakeup: false } }
          : item,
      );
      return { ...next, operationalView: null };
    }
    case "open-sql-in-research": {
      const formatted = action.view ? action.sql : formatSql(action.sql);
      const next = updateResearch(state, action.id, (item) => {
        const shouldSavePrev = hasCustomSql(item.sql) && item.sql.sql.trim() !== formatted.trim();
        const history = shouldSavePrev
          ? pushSqlHistory(item.sql.history, item.sql.sql)
          : item.sql.history;
        const sqlChanged = item.sql.sql !== formatted;
        return {
          ...item,
          view: "sql",
          sql: {
            ...item.sql,
            sql: formatted,
            history,
            run: sqlChanged || item.sql.run.status === "running" ? { status: "idle" } : item.sql.run,
            prefilled: formatted !== DEFAULT_SQL,
            view: action.view,
          },
        };
      });
      return { ...next, activeResearchId: action.id, operationalView: null };
    }
    case "restore-sql-history": {
      const restored = action.sql;
      return updateResearch(state, action.id, (item) => {
        if (item.sql.sql.trim() === restored.trim()) {
          if (item.sql.run.status === "running") {
            return { ...item, sql: { ...item.sql, run: { status: "idle" } } };
          }
          return item;
        }
        const filtered = item.sql.history.filter((entry) => entry.trim() !== restored.trim());
        const history = hasCustomSql(item.sql) ? pushSqlHistory(filtered, item.sql.sql) : filtered;
        return {
          ...item,
          sql: {
            ...item.sql,
            sql: restored,
            history,
            run: { status: "idle" },
            prefilled: restored.trim() !== DEFAULT_SQL.trim(),
            view: action.view,
          },
        };
      });
    }
    case "open-agent-in-research": {
      const next = updateResearch(state, action.id, (item) => {
        let agent = item.agent.unreadWakeup ? { ...item.agent, unreadWakeup: false } : item.agent;
        for (const context of action.contexts ?? []) {
          agent = addAgentContext(agent, context);
        }
        if (action.draft && !agent.draft.trim()) {
          agent = { ...agent, draft: action.draft };
        }
        return { ...item, view: "agent", agent };
      });
      return { ...next, activeResearchId: action.id, operationalView: null };
    }
    case "browse-set-draft": {
      return updateResearch(state, action.id, (item) =>
        item.browse.draft === action.draft
          ? item
          : { ...item, browse: { ...item.browse, draft: action.draft } },
      );
    }
    case "browse-start-submit": {
      const trimmed = action.input.trim();
      if (!trimmed) return state;
      const next = updateResearch(state, action.id, (item) => {
        const rollback = rollbackOf(item.browse, trimmed);
        return {
          ...item,
          view: "browse",
          browse: {
            ...item.browse,
            history: pushHistory(item.browse.history, trimmed, "content"),
            draft: trimmed,
            tab: "content",
            loading: true,
            error: null,
            pending: rollback,
          },
        };
      });
      return { ...next, activeResearchId: action.id, operationalView: null };
    }
    case "browse-start-loading": {
      return updateResearch(state, action.id, (item) => {
        const rollback = rollbackOf(item.browse, item.browse.draft);
        return {
          ...item,
          browse: { ...item.browse, loading: true, error: null, pending: rollback },
        };
      });
    }
    case "browse-start-fetch": {
      return updateResearch(state, action.id, (item) => {
        const rollback = rollbackOf(item.browse, action.url);
        const keepEditedDraft = item.browse.draft !== action.input && item.browse.draft !== action.url;
        const startedAt =
          item.browse.view.kind === "fetching" && item.browse.view.url === action.url
            ? item.browse.view.startedAt
            : action.startedAt;
        return {
          ...item,
          browse: {
            ...item.browse,
            loading: true,
            error: null,
            draft: keepEditedDraft ? item.browse.draft : action.url,
            view: {
              kind: "fetching",
              input: action.input,
              url: action.url,
              phase: action.phase,
              startedAt,
            },
            pending: rollback,
          },
        };
      });
    }
    case "browse-resolve": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        browse: {
          ...item.browse,
          loading: false,
          error: action.view.kind === "error" ? action.view.message : null,
          view: action.view,
          draft: action.draft ?? item.browse.draft,
          pending: undefined,
        },
      }));
    }
    case "browse-cancel": {
      return updateResearch(state, action.id, (item) => {
        if (!item.browse.loading) return item;
        const rollback = item.browse.pending;
        return {
          ...item,
          browse: {
            ...item.browse,
            history: rollback ? rollback.history : item.browse.history,
            tab: rollback ? rollback.tab : item.browse.tab,
            draft: rollback ? rollback.draft : item.browse.draft,
            view: rollback ? rollback.view : item.browse.view,
            loading: false,
            error: null,
            pending: undefined,
          },
        };
      });
    }
    case "browse-select-page-tab": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        browse: {
          ...item.browse,
          tab: action.tab,
          history: setHistoryTab(item.browse.history, action.tab),
        },
      }));
    }
    case "browse-go-back": {
      return updateResearch(state, action.id, (item) => {
        if (!canBack(item.browse.history)) return item;
        const rollback = rollbackOf(item.browse, item.browse.draft);
        const history = stepBack(item.browse.history);
        const entry = currentEntry(history);
        if (!entry) {
          return {
            ...item,
            browse: {
              ...item.browse,
              history,
              draft: "",
              tab: "content",
              loading: false,
              error: null,
              view: { kind: "landing" },
              pending: undefined,
            },
          };
        }
        return {
          ...item,
          browse: {
            ...item.browse,
            history,
            draft: entry.input,
            tab: entry.tab,
            loading: true,
            error: null,
            pending: rollback,
          },
        };
      });
    }
    case "browse-go-forward": {
      return updateResearch(state, action.id, (item) => {
        if (!canForward(item.browse.history)) return item;
        const rollback = rollbackOf(item.browse, item.browse.draft);
        const history = stepForward(item.browse.history);
        const entry = currentEntry(history);
        return {
          ...item,
          browse: {
            ...item.browse,
            history,
            draft: entry?.input ?? item.browse.draft,
            tab: entry?.tab ?? item.browse.tab,
            loading: entry !== null,
            error: null,
            pending: entry !== null ? rollback : undefined,
          },
        };
      });
    }
    case "sql-set-view": {
      return updateResearch(state, action.id, (item) => ({ ...item, sql: { ...item.sql, view: action.view } }));
    }
    case "sql-set-text": {
      return updateResearch(state, action.id, (item) =>
        item.sql.sql === action.sql ? item : { ...item, sql: { ...item.sql, sql: action.sql } },
      );
    }
    case "sql-set-run": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        sql: { ...item.sql, run: action.run },
      }));
    }
    case "agent-set-draft": {
      return updateResearch(state, action.id, (item) =>
        item.agent.draft === action.draft ? item : { ...item, agent: { ...item.agent, draft: action.draft } },
      );
    }
    case "agent-set-harness": {
      return updateResearch(state, action.id, (item) =>
        item.agent.harnessId === action.harnessId
          ? item
          : { ...item, agent: { ...item.agent, harnessId: action.harnessId, model: null, modelNotice: null } },
      );
    }
    case "agent-set-model": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: { ...item.agent, harnessId: action.harnessId, model: action.model },
      }));
    }
    case "agent-add-context": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: addAgentContext(item.agent, action.context),
      }));
    }
    case "agent-remove-context": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: removeAgentContext(item.agent, action.contextId),
      }));
    }
    case "agent-start-turn": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: startAgentTurn(item.agent, action.text, action.contexts, action.startingSession),
      }));
    }
    case "agent-enqueue-prompt": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: enqueueAgentPrompt(item.agent, action.text, action.contexts),
      }));
    }
    case "agent-remove-queued-prompt": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: removeQueuedPrompt(item.agent, action.queueId),
      }));
    }
    case "agent-edit-queued-prompt": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: editQueuedPrompt(item.agent, action.queueId),
      }));
    }
    case "agent-start-queued-turn": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: startQueuedAgentTurn(item.agent, action.queueIds, action.startingSession),
      }));
    }
    case "agent-cancel-turn": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: cancelAgentTurnState(item.agent),
      }));
    }
    case "agent-dismiss-error": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: dismissAgentBannerError(item.agent),
      }));
    }
    case "agent-session-started": {
      return updateResearch(state, action.id, (item) => {
        const cleaned =
          item.agent.sessionId !== action.sessionId ? expireAgentPendingApprovals(item.agent) : item.agent;
        return {
          ...item,
          agent: {
            ...cleaned,
            sessionId: action.sessionId,
            sessionStatus: cleaned.sessionStatus === "starting" ? "streaming" : cleaned.sessionStatus,
          },
        };
      });
    }
    case "agent-session-error": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: applyAgentError(item.agent, action.message),
      }));
    }
    case "agent-event": {
      return updateResearch(state, action.id, (item) => {
        if (item.agent.sessionId !== null && item.agent.sessionId !== action.sessionId) return item;
        if (item.agent.sessionId === null && item.agent.sessionStatus !== "starting") return item;
        const withSession =
          item.agent.sessionId === null && action.event.type !== "closed"
            ? { ...item.agent, sessionId: action.sessionId }
            : item.agent;
        let nextAgent = applyAgentEvent(withSession, action.event);
        const viewingAgent =
          state.operationalView === null && state.activeResearchId === action.id && item.view === "agent";
        if (
          action.event.type === "turnDone" &&
          !viewingAgent &&
          nextAgent.lastTurnOutcome === "completed" &&
          isLatestTurnCrawlWakeup(nextAgent)
        ) {
          nextAgent = { ...nextAgent, unreadWakeup: true };
        }
        return { ...item, agent: nextAgent };
      });
    }
    case "agent-permission-state": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: updateAgentPermissionState(
          item.agent,
          action.requestId,
          action.decision,
          action.error,
          action.sessionId,
        ),
      }));
    }
    case "agent-visual-resolved": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: updateAgentVisualSummary(item.agent, action.itemId, action.summary),
      }));
    }
    case "agent-toggle-crawl-watch": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: toggleAgentCrawlWatch(item.agent, action.itemId),
      }));
    }
    case "agent-settle-crawl": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: settleAgentCrawl(item.agent, action.itemId, action.captured, action.capped, action.stalled, action.message, action.unavailable),
      }));
    }
    case "agent-enqueue-crawl-wakeup": {
      return updateResearch(state, action.id, (item) => ({
        ...item,
        agent: enqueueAgentCrawlWakeup(item.agent, action.crawlKey, action.summary, action.context),
      }));
    }
    default:
      return state;
  }
}
