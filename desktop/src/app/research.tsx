import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useEffectEvent,
  useReducer,
  useRef,
  useState,
} from "react";
import { agentBridge, type AgentPromptContext, type HarnessInfo } from "@/features/agent/bridge";
import {
  CRAWL_POLL_INTERVAL_MS,
  INDEXING_STALL_TIMEOUT_MS,
  type CrawlWatchOptions,
  type CrawlAbsence,
  buildCrawlWakeupContext,
  crawlStatusQueryKey,
  formatCrawlWakeupSummary,
  isCrawlActiveStatus,
} from "@/features/agent/crawl-watch";
import {
  type AgentContextChip,
  type AgentCrawlStatusItem,
  DEFAULT_MODEL,
  type SelectedModel,
  type VisualResolvedSummary,
  chooseHarness,
  isViewMutationTool,
  loadModel,
  nextQueuedTurn,
  saveLastHarnessId,
  saveModel,
  toPromptContexts,
} from "@/features/agent/state";
import {
  type BrowseFetchOptions,
  fetchAndAwaitCapture,
} from "@/features/browse/fetch-now";
import {
  type PageTab,
  currentEntry,
  detectUrlCandidate,
  goBack as stepBack,
  goForward as stepForward,
  isMissingHolderError,
} from "@/features/browse/history";
import { recordPhase } from "@/features/browse/record";
import { control, type CrawlStatus, type Scope } from "@/lib/control";
import { formatSql } from "@/lib/sql";
import {
  type OperationalView,
  type Research,
  type ResearchView,
  activeResearch,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  createInitialResearchState,
  loadSidebarPinned,
  researchReducer,
  saveSidebarPinned,
} from "@/app/research-state";

export type ResearchContextValue = {
  scope: Scope;
  browseFetchOptions?: BrowseFetchOptions;
  researches: Research[];
  activeResearchId: string;
  active: Research;
  operationalView: OperationalView | null;
  sidebarOpen: boolean;
  sidebarPinned: boolean;
  setSidebarOpen: (open: boolean) => void;
  toggleSidebar: () => void;
  toggleSidebarPin: () => void;
  selectResearch: (id: string) => void;
  setResearchView: (view: ResearchView, id?: string) => void;
  newResearch: (options?: {
    view?: ResearchView;
    initialInput?: string;
    initialSql?: string;
    contexts?: AgentContextChip[];
    draft?: string;
    autoFetch?: boolean;
  }) => string;
  closeResearch: (id: string) => void;
  renameResearch: (id: string, name: string) => void;
  openOperational: (view: OperationalView) => void;
  closeOperational: () => void;
  openBrowse: (initialInput?: string, options?: { autoFetch?: boolean; newResearch?: boolean }) => string;
  openSql: (sql?: string, options?: { run?: boolean; newResearch?: boolean; view?: string }) => string;
  setSqlView: (researchId: string, view?: string) => void;
  openAgent: (options?: {
    contexts?: AgentContextChip[];
    draft?: string;
    newResearch?: boolean;
    send?: boolean;
  }) => string;
  startViewAuthor: (request: { contexts: AgentContextChip[]; prompt: string }) => string;
  setBrowseDraft: (researchId: string, draft: string) => void;
  submitBrowse: (researchId: string, input: string) => void;
  openBrowseUrl: (researchId: string, url: string) => void;
  fetchBrowseUrl: (researchId: string, url: string) => void;
  selectBrowsePageTab: (researchId: string, tab: PageTab) => void;
  goBrowseBack: (researchId?: string) => void;
  goBrowseForward: (researchId?: string) => void;
  reloadBrowse: (researchId?: string) => void;
  cancelBrowse: (researchId?: string) => void;
  fillBrowseStarter: (researchId: string, chip: string) => void;
  setSqlText: (researchId: string, sql: string) => void;
  restoreSqlHistory: (researchId: string, sql: string, view?: string) => void;
  runSql: (researchId: string, sqlOverride?: string) => void;
  cancelSql: (researchId: string) => void;
  setAgentDraft: (researchId: string, draft: string) => void;
  setAgentHarness: (researchId: string, harnessId: string | null) => void;
  setAgentModel: (researchId: string, harnessId: string, model: SelectedModel) => void;
  addAgentContext: (researchId: string, context: AgentContextChip) => void;
  removeAgentContext: (researchId: string, contextId: string) => void;
  sendAgentPrompt: (researchId: string, promptText?: string, harnessOverride?: string | null) => Promise<void>;
  enqueueAgentPrompt: (researchId: string, promptText?: string, contextsOverride?: AgentContextChip[]) => void;
  removeQueuedPrompt: (researchId: string, queueId: string) => void;
  editQueuedPrompt: (researchId: string, queueId: string) => void;
  dismissAgentBannerError: (researchId: string) => void;
  cancelAgentTurn: (researchId: string) => Promise<void>;
  respondAgentPermission: (
    researchId: string,
    requestId: string,
    allow: boolean,
    expectedSessionId?: string | null,
  ) => Promise<boolean>;
  updateAgentVisualSummary: (researchId: string, itemId: string, summary: VisualResolvedSummary) => void;
  toggleAgentCrawlWatch: (researchId: string, itemId: string) => void;
  focusOmnibox: () => void;
  registerBrowseInput: (researchId: string, input: HTMLInputElement | null) => void;
};

const ResearchContext = createContext<ResearchContextValue | null>(null);

function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const element = target as { tagName?: string; isContentEditable?: boolean };
  const tag = element.tagName?.toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || Boolean(element.isContentEditable);
}

function hasOpenOverlay(): boolean {
  if (typeof document === "undefined") return false;
  return Boolean(
    document.querySelector('[role="menu"], [role="dialog"], [data-state="open"][data-slot="dropdown-menu-content"]'),
  );
}

function CrawlWatcherEntry({
  researchId,
  item,
  scope,
  pollMs,
  stallTimeoutMs,
  onSettled,
}: {
  researchId: string;
  item: AgentCrawlStatusItem;
  scope: Scope;
  pollMs: number;
  stallTimeoutMs: number;
  onSettled: (researchId: string, itemId: string, crawlKey: string, status: CrawlStatus | undefined, absence: CrawlAbsence) => void;
}) {
  const crawlKey = item.crawlKey!;
  const settledRef = useRef(false);
  const lastStatus = useRef<CrawlStatus | undefined>(undefined);
  const stallRef = useRef<{ ready: number; since: number } | null>(null);
  const emitSettled = useEffectEvent(onSettled);

  const statusQuery = useQuery({
    queryKey: crawlStatusQueryKey(scope, crawlKey),
    queryFn: () => control.crawlStatus(scope, crawlKey),
    refetchIntervalInBackground: item.watch === "watching",
    networkMode: "always",
    retry: false,
    refetchInterval: (query) => {
      if (settledRef.current) return false;
      const data = query.state.data;
      if (data === null || data === "statusLost") return false;
      if (!data) return pollMs;
      return isCrawlActiveStatus(data) ? pollMs : false;
    },
  });

  useEffect(() => {
    const data = statusQuery.data;
    if (data === undefined || settledRef.current || item.state !== "accepted") return;
    if (data === null || data === "statusLost") {
      settledRef.current = true;
      emitSettled(researchId, item.id, crawlKey, lastStatus.current, data ?? "leftList");
      return;
    }
    if (data.state === "gone") {
      settledRef.current = true;
      emitSettled(researchId, item.id, crawlKey, data, "gone");
      return;
    }
    lastStatus.current = data;

    if (data.state !== "finished" && data.state !== "limit_reached") {
      stallRef.current = null;
      return;
    }
    const status = statusQuery.isError ? { ...data, ready_last_known: true } : data;
    function settle() {
      if (settledRef.current) return;
      settledRef.current = true;
      emitSettled(researchId, item.id, crawlKey, status, undefined);
    }
    if (!isCrawlActiveStatus(status)) {
      settle();
      return;
    }
    if (item.watch !== "watching") return;
    const now = Date.now();
    if (stallRef.current?.ready !== status.ready_captures) {
      stallRef.current = { ready: status.ready_captures, since: now };
    }
    const remaining = Math.max(0, stallRef.current.since + stallTimeoutMs - now);
    const timer = window.setTimeout(settle, remaining);
    return () => window.clearTimeout(timer);
  }, [statusQuery.data, statusQuery.isError, item.id, item.state, item.watch, researchId, crawlKey, stallTimeoutMs]);

  return null;
}

export function ResearchProvider({
  scope,
  browseFetchOptions,
  crawlWatchOptions,
  children,
}: {
  scope: Scope;
  browseFetchOptions?: BrowseFetchOptions;
  crawlWatchOptions?: CrawlWatchOptions;
  children: ReactNode;
}) {
  const queryClient = useQueryClient();
  const [state, dispatch] = useReducer(researchReducer, "research-1", createInitialResearchState);
  const [sidebarPinned, setSidebarPinned] = useState(loadSidebarPinned);
  const [sidebarOpen, setSidebarOpenState] = useState(sidebarPinned);
  const stateRef = useRef(state);
  stateRef.current = state;
  const sidebarPinnedRef = useRef(sidebarPinned);
  sidebarPinnedRef.current = sidebarPinned;
  const sidebarOpenRef = useRef(sidebarOpen);
  sidebarOpenRef.current = sidebarOpen;

  const idSeqRef = useRef(1);
  const nextId = () => {
    idSeqRef.current += 1;
    return `research-${idSeqRef.current}`;
  };

  const browseControllersRef = useRef<Map<string, AbortController>>(new Map());
  const browseRequestIdsRef = useRef<Map<string, number>>(new Map());
  const sqlControllersRef = useRef<Map<string, AbortController>>(new Map());
  const sqlRequestIdsRef = useRef<Map<string, number>>(new Map());
  const agentSessionsRef = useRef<Map<string, string>>(new Map());
  const agentStartEpochRef = useRef<Map<string, number>>(new Map());
  const scopeEpochRef = useRef(0);
  const closedResearchesRef = useRef<Set<string>>(new Set());
  const pendingAgentSendsRef = useRef<{ id: string; text: string; scopeEpoch: number }[]>([]);
  const browseInputsRef = useRef<Map<string, HTMLInputElement>>(new Map());
  const pendingFocusOmniboxRef = useRef<string | null>(null);

  const registerBrowseInput = useCallback((researchId: string, input: HTMLInputElement | null) => {
    if (input) {
      browseInputsRef.current.set(researchId, input);
      if (pendingFocusOmniboxRef.current === researchId) {
        pendingFocusOmniboxRef.current = null;
        input.focus();
        input.select();
      }
    } else {
      browseInputsRef.current.delete(researchId);
    }
  }, []);

  function setSidebarOpen(open: boolean) {
    setSidebarOpenState(sidebarPinnedRef.current ? true : open);
  }

  function toggleSidebar() {
    if (sidebarPinnedRef.current) {
      saveSidebarPinned(false);
      setSidebarPinned(false);
      setSidebarOpenState(false);
      return;
    }
    setSidebarOpenState((open) => !open);
  }

  function toggleSidebarPin() {
    const next = !sidebarPinnedRef.current;
    saveSidebarPinned(next);
    setSidebarPinned(next);
    setSidebarOpenState(next);
  }

  function closeAgentSessionForResearch(researchId: string) {
    const sessionId = agentSessionsRef.current.get(researchId);
    agentSessionsRef.current.delete(researchId);
    if (sessionId) {
      void agentBridge.closeSession(sessionId).catch(() => {});
    }
  }

  function closeAllAgentSessions() {
    const ids = [...agentSessionsRef.current.values()];
    agentSessionsRef.current.clear();
    for (const sessionId of ids) {
      void agentBridge.closeSession(sessionId).catch(() => {});
    }
  }

  function abortBrowse(researchId: string) {
    browseControllersRef.current.get(researchId)?.abort();
    browseControllersRef.current.delete(researchId);
    browseRequestIdsRef.current.set(researchId, (browseRequestIdsRef.current.get(researchId) ?? 0) + 1);
  }

  function abortSql(researchId: string) {
    sqlControllersRef.current.get(researchId)?.abort();
    sqlControllersRef.current.delete(researchId);
    sqlRequestIdsRef.current.set(researchId, (sqlRequestIdsRef.current.get(researchId) ?? 0) + 1);
  }

  useEffect(() => {
    let active = true;
    let stop: (() => void) | null = null;
    void agentBridge
      .listen((envelope) => {
        if (!active) return;
        if (envelope.event.type === "closed") {
          if (agentSessionsRef.current.get(envelope.tabId) === envelope.sessionId) {
            agentSessionsRef.current.delete(envelope.tabId);
          }
        }
        if (envelope.event.type === "choiceUnavailable") {
          const harnessId = stateRef.current.researches.find((entry) => entry.id === envelope.tabId)?.agent.harnessId;
          if (harnessId) saveModel(harnessId, DEFAULT_MODEL);
        }
        if (envelope.event.type === "toolCallUpdate") {
          const event = envelope.event;
          const status = (event.status ?? "").toLowerCase();
          if (status === "completed" || status === "complete" || status === "done") {
            let isViewMutation = isViewMutationTool(event.name);
            if (!isViewMutation) {
              const research = stateRef.current.researches.find((entry) => entry.id === envelope.tabId);
              if (research) {
                const existing = research.agent.items.find(
                  (item) => item.kind === "tool" && item.toolCallId === event.id,
                );
                if (existing?.kind === "tool" && isViewMutationTool(existing.toolName)) {
                  isViewMutation = true;
                }
              }
            }
            if (isViewMutation) {
              void queryClient.invalidateQueries({ queryKey: ["views"] });
            }
          }
        }
        dispatch({
          type: "agent-event",
          id: envelope.tabId,
          sessionId: envelope.sessionId,
          event: envelope.event,
        });
      })
      .then((unlisten) => {
        if (active) {
          stop = unlisten;
        } else {
          unlisten();
        }
      });
    return () => {
      active = false;
      stop?.();
    };
  }, []);

  useEffect(
    () => () => {
      scopeEpochRef.current += 1;
      closeAllAgentSessions();
    },
    [scope.generation, scope.networkId],
  );

  useEffect(
    () => () => {
      scopeEpochRef.current += 1;
      for (const controller of browseControllersRef.current.values()) controller.abort();
      for (const controller of sqlControllersRef.current.values()) controller.abort();
      browseControllersRef.current.clear();
      sqlControllersRef.current.clear();
      closeAllAgentSessions();
    },
    [],
  );

  useEffect(() => {
    const targetId = pendingFocusOmniboxRef.current;
    if (!targetId) return;
    if (state.operationalView !== null || state.activeResearchId !== targetId) return;
    const current = activeResearch(state);
    if (current.view !== "browse") return;
    const input = browseInputsRef.current.get(targetId);
    if (input) {
      pendingFocusOmniboxRef.current = null;
      input.focus();
      input.select();
    }
  }, [state]);

  async function runBrowseFetch(
    researchId: string,
    input: string,
    targetUrl: string,
    controller: AbortController,
    reqId: number,
  ) {
    const startedAt = Date.now();
    const outcome = await fetchAndAwaitCapture(
      scope,
      input,
      targetUrl,
      controller.signal,
      (phase) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(researchId) !== reqId) return;
        dispatch({ type: "browse-start-fetch", id: researchId, input, url: targetUrl, phase, startedAt });
      },
      browseFetchOptions,
    );
    if (controller.signal.aborted || browseRequestIdsRef.current.get(researchId) !== reqId) return;
    browseControllersRef.current.delete(researchId);
    if (outcome.kind === "aborted") return;
    if (outcome.kind === "found") {
      dispatch({
        type: "browse-resolve",
        id: researchId,
        view: { kind: "page", input, reply: outcome.reply, hit: outcome.hit },
        draft: outcome.hit.url,
      });
      return;
    }
    if (outcome.kind === "timeout") {
      dispatch({
        type: "browse-resolve",
        id: researchId,
        view: {
          kind: "uncaptured",
          input,
          url: targetUrl,
          reply: outcome.reply,
          networkDetail: outcome.networkDetail,
          fetchRequested: true,
        },
        draft: targetUrl,
      });
      return;
    }
    dispatch({
      type: "browse-resolve",
      id: researchId,
      view: {
        kind: "error",
        input,
        message: outcome.message,
        title: outcome.kind === "fetch-error" ? "Could not fetch page" : undefined,
        url: targetUrl,
        autoFetch: true,
      },
      draft: targetUrl,
    });
  }

  function runBrowseLookup(researchId: string, input: string, options?: { autoFetch?: boolean }) {
    const trimmed = input.trim();
    const autoFetch = options?.autoFetch ?? false;
    abortBrowse(researchId);
    const reqId = browseRequestIdsRef.current.get(researchId) ?? 1;
    if (!trimmed) {
      dispatch({ type: "browse-resolve", id: researchId, view: { kind: "landing" } });
      return;
    }

    const controller = new AbortController();
    browseControllersRef.current.set(researchId, controller);

    control.query(trimmed, controller.signal, scope).then(
      (reply) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(researchId) !== reqId) return;
        if (reply.mode === "navigation") {
          if (reply.results.length > 0) {
            browseControllersRef.current.delete(researchId);
            const hit = reply.results[0];
            dispatch({
              type: "browse-resolve",
              id: researchId,
              view: { kind: "page", input: trimmed, reply, hit },
              draft: hit.url,
            });
          } else {
            const targetUrl = reply.targetUrl ?? detectUrlCandidate(trimmed) ?? trimmed;
            if (autoFetch) {
              void runBrowseFetch(researchId, trimmed, targetUrl, controller, reqId);
            } else {
              browseControllersRef.current.delete(researchId);
              dispatch({
                type: "browse-resolve",
                id: researchId,
                view: { kind: "uncaptured", input: trimmed, url: targetUrl, reply, networkDetail: null },
                draft: targetUrl,
              });
            }
          }
        } else {
          browseControllersRef.current.delete(researchId);
          dispatch({
            type: "browse-resolve",
            id: researchId,
            view: { kind: "results", input: trimmed, reply },
          });
        }
      },
      (error: unknown) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(researchId) !== reqId) return;
        const message = error instanceof Error ? error.message : String(error);
        const candidateUrl = isMissingHolderError(message) ? detectUrlCandidate(trimmed) : null;
        if (candidateUrl) {
          if (autoFetch) {
            void runBrowseFetch(researchId, trimmed, candidateUrl, controller, reqId);
          } else {
            browseControllersRef.current.delete(researchId);
            dispatch({
              type: "browse-resolve",
              id: researchId,
              view: {
                kind: "uncaptured",
                input: trimmed,
                url: candidateUrl,
                reply: null,
                networkDetail: message,
              },
            });
          }
        } else {
          browseControllersRef.current.delete(researchId);
          dispatch({
            type: "browse-resolve",
            id: researchId,
            view: { kind: "error", input: trimmed, message },
          });
        }
      },
    );
  }

  function selectResearch(id: string) {
    dispatch({ type: "select-research", id });
    if (!sidebarPinnedRef.current) setSidebarOpenState(false);
  }

  function setResearchView(view: ResearchView, id?: string) {
    const targetId = id ?? activeResearch(stateRef.current).id;
    dispatch({ type: "set-view", id: targetId, view });
  }

  function newResearch(options?: {
    view?: ResearchView;
    initialInput?: string;
    initialSql?: string;
    contexts?: AgentContextChip[];
    draft?: string;
    autoFetch?: boolean;
  }): string {
    const id = nextId();
    const trimmed = options?.initialInput?.trim() ?? "";
    dispatch({
      type: "new-research",
      id,
      view: options?.view,
      initialInput: trimmed || undefined,
      initialSql: options?.initialSql,
      contexts: options?.contexts,
      draft: options?.draft,
    });
    if (trimmed) {
      runBrowseLookup(id, trimmed, { autoFetch: options?.autoFetch ?? false });
    }
    if (!sidebarPinnedRef.current) setSidebarOpenState(false);
    return id;
  }

  function renameResearch(id: string, name: string) {
    dispatch({ type: "rename-research", id, name });
  }

  function closeResearch(id: string) {
    closedResearchesRef.current.add(id);
    agentStartEpochRef.current.set(id, (agentStartEpochRef.current.get(id) ?? 0) + 1);
    abortBrowse(id);
    abortSql(id);
    closeAgentSessionForResearch(id);
    browseRequestIdsRef.current.delete(id);
    sqlRequestIdsRef.current.delete(id);
    browseInputsRef.current.delete(id);
    dispatch({ type: "close-research", id, replacementId: nextId() });
  }

  function openOperational(view: OperationalView) {
    dispatch({ type: "open-operational", view });
    if (!sidebarPinnedRef.current) setSidebarOpenState(false);
  }

  function closeOperational() {
    dispatch({ type: "close-operational" });
  }

  function openBrowse(initialInput?: string, options?: { autoFetch?: boolean; newResearch?: boolean }): string {
    const trimmed = initialInput?.trim() ?? "";
    if (options?.newResearch) {
      return newResearch({ view: "browse", initialInput: trimmed || undefined, autoFetch: options.autoFetch });
    }
    const target = activeResearch(stateRef.current);
    if (!trimmed) {
      dispatch({ type: "set-view", id: target.id, view: "browse" });
      return target.id;
    }
    dispatch({ type: "browse-start-submit", id: target.id, input: trimmed });
    runBrowseLookup(target.id, trimmed, { autoFetch: options?.autoFetch ?? false });
    return target.id;
  }

  function setSqlView(researchId: string, view?: string) {
    dispatch({ type: "sql-set-view", id: researchId, view });
  }

  function openSql(sql?: string, options?: { run?: boolean; newResearch?: boolean; view?: string }): string {
    if (options?.newResearch) {
      const id = newResearch({ view: "sql", initialSql: sql });
      if (options.run && sql && sql.trim()) {
        runSql(id, sql);
      }
      return id;
    }
    const target = activeResearch(stateRef.current);
    if (sql !== undefined) {
      const formatted = options?.view ? sql : formatSql(sql);
      if (options?.run || target.sql.sql !== formatted || target.sql.run.status === "running") {
        abortSql(target.id);
      }
      dispatch({ type: "open-sql-in-research", id: target.id, sql, view: options?.view });
      if (options?.run && sql.trim()) {
        runSql(target.id, formatted);
      }
      return target.id;
    }
    dispatch({ type: "set-view", id: target.id, view: "sql" });
    return target.id;
  }

  function openAgent(options?: {
    contexts?: AgentContextChip[];
    draft?: string;
    newResearch?: boolean;
    send?: boolean;
  }): string {
    const promptText = options?.draft?.trim() ?? "";
    const shouldSend = Boolean(options?.send && promptText);
    const current = activeResearch(stateRef.current);
    const inNewResearch = options?.newResearch || current.agent.task !== "chat";
    const draft = shouldSend ? undefined : options?.draft;
    const id = inNewResearch
      ? newResearch({ view: "agent", contexts: options?.contexts, draft })
      : current.id;
    if (!inNewResearch) {
      dispatch({ type: "open-agent-in-research", id, contexts: options?.contexts, draft });
    }
    if (shouldSend) {
      pendingAgentSendsRef.current.push({
        id,
        text: promptText,
        scopeEpoch: scopeEpochRef.current,
      });
    }
    return id;
  }

  function startViewAuthor({ contexts, prompt }: { contexts: AgentContextChip[]; prompt: string }): string {
    const id = nextId();
    dispatch({ type: "new-research", id, view: "agent", contexts, task: "viewAuthor", background: true });
    pendingAgentSendsRef.current.push({ id, text: prompt, scopeEpoch: scopeEpochRef.current });
    return id;
  }

  function setBrowseDraft(researchId: string, draft: string) {
    dispatch({ type: "browse-set-draft", id: researchId, draft });
  }

  function submitBrowse(researchId: string, raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) return;
    dispatch({ type: "browse-start-submit", id: researchId, input: trimmed });
    runBrowseLookup(researchId, trimmed, { autoFetch: true });
  }

  function openBrowseUrl(researchId: string, url: string) {
    submitBrowse(researchId, url);
  }

  function fetchBrowseUrl(researchId: string, url: string) {
    const trimmed = url.trim();
    if (!trimmed) return;
    abortBrowse(researchId);
    const reqId = browseRequestIdsRef.current.get(researchId) ?? 1;
    const controller = new AbortController();
    browseControllersRef.current.set(researchId, controller);
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    const input = (found ? currentEntry(found.browse.history)?.input : null) ?? trimmed;
    void runBrowseFetch(researchId, input, trimmed, controller, reqId);
  }

  function selectBrowsePageTab(researchId: string, tab: PageTab) {
    dispatch({ type: "browse-select-page-tab", id: researchId, tab });
  }

  function goBrowseBack(researchId?: string) {
    const id = researchId ?? activeResearch(stateRef.current).id;
    const found = stateRef.current.researches.find((item) => item.id === id);
    if (!found || !canBrowseBack(found.browse)) return;
    const nextHistory = stepBack(found.browse.history);
    const entry = currentEntry(nextHistory);
    if (!entry) {
      abortBrowse(id);
      dispatch({ type: "browse-go-back", id });
      return;
    }
    dispatch({ type: "browse-go-back", id });
    runBrowseLookup(id, entry.input);
  }

  function goBrowseForward(researchId?: string) {
    const id = researchId ?? activeResearch(stateRef.current).id;
    const found = stateRef.current.researches.find((item) => item.id === id);
    if (!found || !canBrowseForward(found.browse)) return;
    const nextHistory = stepForward(found.browse.history);
    const entry = currentEntry(nextHistory);
    dispatch({ type: "browse-go-forward", id });
    if (entry) {
      runBrowseLookup(id, entry.input);
    }
  }

  function reloadBrowse(researchId?: string) {
    const id = researchId ?? activeResearch(stateRef.current).id;
    const found = stateRef.current.researches.find((item) => item.id === id);
    if (!found || !canBrowseReload(found.browse)) return;
    const entry = currentEntry(found.browse.history);
    if (!entry) return;
    const autoFetch = found.browse.view.kind === "error" && Boolean(found.browse.view.autoFetch);
    dispatch({ type: "browse-start-loading", id });
    runBrowseLookup(id, entry.input, { autoFetch });
  }

  function cancelBrowse(researchId?: string) {
    const id = researchId ?? activeResearch(stateRef.current).id;
    abortBrowse(id);
    dispatch({ type: "browse-cancel", id });
  }

  function fillBrowseStarter(researchId: string, chip: string) {
    dispatch({ type: "browse-set-draft", id: researchId, draft: chip });
    browseInputsRef.current.get(researchId)?.focus();
  }

  function setSqlText(researchId: string, sql: string) {
    dispatch({ type: "sql-set-text", id: researchId, sql });
  }

  function restoreSqlHistory(researchId: string, sql: string, view?: string) {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return;
    if (found.sql.sql.trim() !== sql.trim() || found.sql.run.status === "running") {
      abortSql(researchId);
    }
    dispatch({ type: "restore-sql-history", id: researchId, sql, view });
  }

  function runSql(researchId: string, sqlOverride?: string) {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found && sqlOverride === undefined) return;
    if (found && found.sql.run.status === "running" && sqlOverride === undefined) return;
    const sql = sqlOverride ?? found?.sql.sql ?? "";
    if (sql.trim() === "") return;

    abortSql(researchId);
    const reqId = sqlRequestIdsRef.current.get(researchId) ?? 1;
    const controller = new AbortController();
    sqlControllersRef.current.set(researchId, controller);
    dispatch({ type: "sql-set-run", id: researchId, run: { status: "running", id: reqId, startedAt: Date.now() } });

    control.sql(sql, controller.signal, scope).then(
      (result) => {
        if (controller.signal.aborted || sqlRequestIdsRef.current.get(researchId) !== reqId) return;
        sqlControllersRef.current.delete(researchId);
        dispatch({ type: "sql-set-run", id: researchId, run: { status: "done", id: reqId, result, sql } });
      },
      (error: unknown) => {
        if (controller.signal.aborted || sqlRequestIdsRef.current.get(researchId) !== reqId) return;
        sqlControllersRef.current.delete(researchId);
        dispatch({
          type: "sql-set-run",
          id: researchId,
          run: { status: "failed", id: reqId, message: error instanceof Error ? error.message : String(error), sql },
        });
      },
    );
  }

  function cancelSql(researchId: string) {
    abortSql(researchId);
    dispatch({ type: "sql-set-run", id: researchId, run: { status: "idle" } });
  }

  function setAgentDraft(researchId: string, draft: string) {
    dispatch({ type: "agent-set-draft", id: researchId, draft });
  }

  function setAgentHarness(researchId: string, harnessId: string | null) {
    if (harnessId) saveLastHarnessId(harnessId);
    dispatch({ type: "agent-set-harness", id: researchId, harnessId });
  }

  function setAgentModel(researchId: string, harnessId: string, model: SelectedModel) {
    saveModel(harnessId, model);
    dispatch({ type: "agent-set-model", id: researchId, harnessId, model });
  }

  function addAgentContext(researchId: string, context: AgentContextChip) {
    dispatch({ type: "agent-add-context", id: researchId, context });
  }

  function removeAgentContext(researchId: string, contextId: string) {
    dispatch({ type: "agent-remove-context", id: researchId, contextId });
  }

  function enqueueAgentPrompt(researchId: string, promptText?: string, contextsOverride?: AgentContextChip[]) {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return;
    const text = (promptText ?? found.agent.draft).trim();
    if (!text) return;
    dispatch({
      type: "agent-enqueue-prompt",
      id: researchId,
      text,
      contexts: contextsOverride ? [...contextsOverride] : [...found.agent.contexts],
    });
  }

  function removeQueuedPrompt(researchId: string, queueId: string) {
    dispatch({ type: "agent-remove-queued-prompt", id: researchId, queueId });
  }

  function editQueuedPrompt(researchId: string, queueId: string) {
    dispatch({ type: "agent-edit-queued-prompt", id: researchId, queueId });
  }

  function dismissAgentBannerError(researchId: string) {
    dispatch({ type: "agent-dismiss-error", id: researchId });
  }

  async function deliverAgentPrompt(
    researchId: string,
    text: string,
    contexts: AgentPromptContext[],
    existingSessionId: string | null,
    harnessOverride: string | null,
  ): Promise<void> {
    const startEpoch = (agentStartEpochRef.current.get(researchId) ?? 0) + 1;
    agentStartEpochRef.current.set(researchId, startEpoch);
    const capturedScopeEpoch = scopeEpochRef.current;
    const isStale = () =>
      closedResearchesRef.current.has(researchId) ||
      scopeEpochRef.current !== capturedScopeEpoch ||
      agentStartEpochRef.current.get(researchId) !== startEpoch;

    const agent = stateRef.current.researches.find((item) => item.id === researchId)?.agent;
    const selected = agent?.model ?? loadModel(harnessOverride);
    if (agent && !agent.model) {
      dispatch({ type: "agent-set-model", id: researchId, harnessId: harnessOverride, model: selected });
    }

    let sessionId = existingSessionId;
    if (!sessionId) {
      try {
        const start = agent?.task === "viewAuthor" ? agentBridge.startViewAuthor : agentBridge.startSession;
        const started = await start({
          tabId: researchId,
          generation: scope.generation,
          networkId: scope.networkId,
          harnessOverride,
        });
        if (isStale()) {
          void agentBridge.closeSession(started).catch(() => {});
          return;
        }
        sessionId = started;
        agentSessionsRef.current.set(researchId, started);
        dispatch({ type: "agent-session-started", id: researchId, sessionId: started });
      } catch (error: unknown) {
        if (isStale()) return;
        dispatch({
          type: "agent-session-error",
          id: researchId,
          message: error instanceof Error ? error.message : String(error),
        });
        return;
      }
    }

    if (isStale()) return;
    try {
      await agentBridge.prompt(sessionId, text, contexts, { model: selected.model, level: selected.level });
    } catch (error: unknown) {
      if (isStale()) return;
      dispatch({
        type: "agent-session-error",
        id: researchId,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function sendAgentPrompt(
    researchId: string,
    promptText?: string,
    harnessOverride?: string | null,
  ): Promise<void> {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return;
    if (found.agent.sessionStatus === "starting" || found.agent.sessionStatus === "streaming") return;

    const text = (promptText ?? found.agent.draft).trim();
    if (!text) return;

    const attached = [...found.agent.contexts];
    const existingSessionId = found.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
    const needsSession = existingSessionId === null;

    const effectiveHarness = harnessOverride ?? found.agent.harnessId ?? null;
    if (effectiveHarness) saveLastHarnessId(effectiveHarness);

    dispatch({
      type: "agent-start-turn",
      id: researchId,
      text,
      contexts: attached,
      startingSession: needsSession,
    });

    await deliverAgentPrompt(researchId, text, toPromptContexts(attached), existingSessionId, effectiveHarness);
  }

  const dispatchNextQueuedPrompt = useEffectEvent((researchId: string) => {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return;
    const entries = nextQueuedTurn(found.agent);
    if (entries.length === 0) return;
    const existingSessionId = found.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
    const needsSession = existingSessionId === null;
    dispatch({
      type: "agent-start-queued-turn",
      id: researchId,
      queueIds: entries.map((entry) => entry.id),
      startingSession: needsSession,
    });
    const nextContexts = entries.flatMap((entry) =>
      entry.crawlWakeup ? [entry.crawlWakeup.context] : toPromptContexts(entry.contexts),
    );
    void deliverAgentPrompt(
      researchId,
      entries[0].text,
      nextContexts,
      existingSessionId,
      found.agent.harnessId ?? null,
    );
  });

  const dispatchPendingAgentSend = useEffectEvent(
    (entry: { id: string; text: string; scopeEpoch: number }) => {
      const trySend = (harnesses: HarnessInfo[]) => {
        if (closedResearchesRef.current.has(entry.id) || scopeEpochRef.current !== entry.scopeEpoch) return;
        const found = stateRef.current.researches.find((item) => item.id === entry.id);
        if (!found) return;
        if (found.agent.sessionStatus === "starting" || found.agent.sessionStatus === "streaming") {
          enqueueAgentPrompt(entry.id, entry.text);
          return;
        }
        const chosen = chooseHarness(harnesses, found.agent.harnessId);
        if (!chosen) {
          if (!found.agent.draft.trim()) {
            dispatch({ type: "agent-set-draft", id: entry.id, draft: entry.text });
          }
          return;
        }
        void sendAgentPrompt(entry.id, entry.text, chosen.id);
      };

      const found = stateRef.current.researches.find((item) => item.id === entry.id);
      if (!found) return;
      if (found.agent.sessionStatus === "starting" || found.agent.sessionStatus === "streaming") {
        enqueueAgentPrompt(entry.id, entry.text);
        return;
      }

      const cached = queryClient.getQueryData<HarnessInfo[]>(["agent", "harnesses"]);
      if (cached) {
        trySend(cached);
        return;
      }

      void queryClient
        .fetchQuery({
          queryKey: ["agent", "harnesses"],
          queryFn: () => agentBridge.harnesses(false),
          staleTime: 30_000,
        })
        .then(trySend, () => {
          if (closedResearchesRef.current.has(entry.id) || scopeEpochRef.current !== entry.scopeEpoch) return;
          const latest = stateRef.current.researches.find((item) => item.id === entry.id);
          if (latest && !latest.agent.draft.trim()) {
            dispatch({ type: "agent-set-draft", id: entry.id, draft: entry.text });
          }
        });
    },
  );

  useEffect(() => {
    if (pendingAgentSendsRef.current.length > 0) {
      const pending = pendingAgentSendsRef.current.splice(0);
      for (const entry of pending) {
        dispatchPendingAgentSend(entry);
      }
    }
    for (const item of state.researches) {
      dispatchNextQueuedPrompt(item.id);
      const { task, sessionStatus, queuedPrompts } = item.agent;
      if (task !== "viewAuthor" || sessionStatus !== "ready" || queuedPrompts.length > 0) continue;
      if (recordPhase(item.agent).kind === "saved") closeAgentSessionForResearch(item.id);
    }
  }, [state.researches]);

  async function cancelAgentTurn(researchId: string): Promise<void> {
    agentStartEpochRef.current.set(researchId, (agentStartEpochRef.current.get(researchId) ?? 0) + 1);
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    const sessionId = found?.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
    dispatch({ type: "agent-cancel-turn", id: researchId });
    if (!sessionId) return;
    try {
      await agentBridge.cancelTurn(sessionId);
    } catch (error: unknown) {
      dispatch({
        type: "agent-session-error",
        id: researchId,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function respondAgentPermission(
    researchId: string,
    requestId: string,
    allow: boolean,
    expectedSessionId?: string | null,
  ): Promise<boolean> {
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return false;
    const sessionId = found.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
    if (!sessionId) return false;
    if (expectedSessionId !== undefined && expectedSessionId !== null && expectedSessionId !== sessionId) return false;
    const matching = found.agent.items.find(
      (item): item is Extract<typeof item, { kind: "crawl-approval" | "view-approval" }> =>
        (item.kind === "crawl-approval" || item.kind === "view-approval") &&
        item.requestId === requestId &&
        item.decision === "pending" &&
        (item.sessionId == null || item.sessionId === sessionId),
    );
    if (!matching) return false;
    const matchSessionId = matching.sessionId ?? null;
    dispatch({
      type: "agent-permission-state",
      id: researchId,
      requestId,
      sessionId: matchSessionId,
      decision: allow ? "approving" : "declining",
    });
    try {
      await agentBridge.respondPermission(sessionId, requestId, allow);
      const latest = stateRef.current.researches.find((item) => item.id === researchId);
      const latestSessionId = latest?.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
      if (latestSessionId !== sessionId) return false;
      dispatch({
        type: "agent-permission-state",
        id: researchId,
        requestId,
        sessionId: matchSessionId,
        decision: allow ? "approved" : "declined",
      });
      return true;
    } catch (error: unknown) {
      const latest = stateRef.current.researches.find((item) => item.id === researchId);
      const latestSessionId = latest?.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
      if (latestSessionId !== sessionId) return false;
      dispatch({
        type: "agent-permission-state",
        id: researchId,
        requestId,
        sessionId: matchSessionId,
        decision: "pending",
        error: error instanceof Error ? error.message : String(error),
      });
      return false;
    }
  }

  function updateAgentVisualSummary(researchId: string, itemId: string, summary: VisualResolvedSummary) {
    dispatch({ type: "agent-visual-resolved", id: researchId, itemId, summary });
  }

  function toggleAgentCrawlWatch(researchId: string, itemId: string) {
    dispatch({ type: "agent-toggle-crawl-watch", id: researchId, itemId });
  }

  function handleCrawlSettled(
    researchId: string,
    itemId: string,
    crawlKey: string,
    status: CrawlStatus | undefined,
    absence: CrawlAbsence,
  ) {
    if (closedResearchesRef.current.has(researchId)) return;
    const found = stateRef.current.researches.find((item) => item.id === researchId);
    if (!found) return;
    const item = found.agent.items.find(
      (entry): entry is AgentCrawlStatusItem => entry.kind === "crawl-status" && entry.id === itemId,
    );
    if (!item || item.state !== "accepted") return;

    const shouldWake = item.watch === "watching";
    const summary = formatCrawlWakeupSummary(crawlKey, status, absence);
    dispatch({
      type: "agent-settle-crawl",
      id: researchId,
      itemId,
      unavailable: absence === "leftList" ? undefined : absence,
      captured: absence ? null : status?.captures ?? null,
      capped: status?.state === "limit_reached",
      stalled: !absence && Boolean(status && isCrawlActiveStatus(status)),
      message: absence ? summary : undefined,
    });

    if (!shouldWake || found.agent.sessionStatus === "closed") return;
    const existingSessionId = found.agent.sessionId ?? agentSessionsRef.current.get(researchId) ?? null;
    if (!existingSessionId) return;

    dispatch({
      type: "agent-enqueue-crawl-wakeup",
      id: researchId,
      crawlKey,
      summary,
      context: buildCrawlWakeupContext(crawlKey, status, absence),
    });
  }

  function focusOmnibox() {
    const current = activeResearch(stateRef.current);
    if (stateRef.current.operationalView !== null || current.view !== "browse") {
      pendingFocusOmniboxRef.current = current.id;
      dispatch({ type: "set-view", id: current.id, view: "browse" });
      return;
    }
    const target = browseInputsRef.current.get(current.id);
    target?.focus();
    target?.select();
  }

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if (event.ctrlKey && !event.metaKey && !event.altKey && event.key === "Tab") {
      if (stateRef.current.operationalView !== null) {
        event.preventDefault();
        closeOperational();
        return;
      }
      const list = stateRef.current.researches;
      if (list.length > 1) {
        event.preventDefault();
        const index = list.findIndex((item) => item.id === stateRef.current.activeResearchId);
        const delta = event.shiftKey ? -1 : 1;
        const next = list[(index + delta + list.length) % list.length];
        selectResearch(next.id);
      }
      return;
    }

    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();

    if (mod && !event.shiftKey && !event.altKey && key === "t") {
      event.preventDefault();
      newResearch();
      return;
    }
    if (mod && !event.shiftKey && !event.altKey && key === "w") {
      event.preventDefault();
      if (stateRef.current.operationalView !== null) {
        closeOperational();
      } else {
        closeResearch(activeResearch(stateRef.current).id);
      }
      return;
    }
    if (mod && !event.shiftKey && !event.altKey && event.key === "\\") {
      event.preventDefault();
      toggleSidebar();
      return;
    }
    if (mod && !event.shiftKey && !event.altKey && key === "l") {
      event.preventDefault();
      focusOmnibox();
      return;
    }

    if (event.key === "Escape" && !event.defaultPrevented && !hasOpenOverlay() && sidebarOpenRef.current && !sidebarPinnedRef.current) {
      event.preventDefault();
      setSidebarOpenState(false);
      return;
    }

    const current = activeResearch(stateRef.current);
    const inOperational = stateRef.current.operationalView !== null;

    if (!inOperational && current.view === "browse") {
      if (event.metaKey && event.key === "[") {
        event.preventDefault();
        goBrowseBack(current.id);
        return;
      }
      if (event.metaKey && event.key === "]") {
        event.preventDefault();
        goBrowseForward(current.id);
        return;
      }
      if (event.altKey && event.key === "ArrowLeft" && !isEditableTarget(event.target)) {
        event.preventDefault();
        goBrowseBack(current.id);
        return;
      }
      if (event.altKey && event.key === "ArrowRight" && !isEditableTarget(event.target)) {
        event.preventDefault();
        goBrowseForward(current.id);
        return;
      }
      if (event.key === "Escape" && current.browse.loading) {
        event.preventDefault();
        cancelBrowse(current.id);
        return;
      }
    }

    if (!inOperational && current.view === "sql" && event.key === "Escape" && current.sql.run.status === "running") {
      event.preventDefault();
      cancelSql(current.id);
      return;
    }

    if (
      !event.defaultPrevented &&
      !inOperational &&
      current.view === "agent" &&
      event.key === "Escape" &&
      (current.agent.sessionStatus === "starting" || current.agent.sessionStatus === "streaming")
    ) {
      event.preventDefault();
      void cancelAgentTurn(current.id);
      return;
    }

    if (!event.defaultPrevented && event.key === "Escape" && !hasOpenOverlay() && inOperational && !isEditableTarget(event.target)) {
      event.preventDefault();
      closeOperational();
    }
  });

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const current = activeResearch(state);

  const value: ResearchContextValue = {
    scope,
    browseFetchOptions,
    researches: state.researches,
    activeResearchId: state.activeResearchId,
    active: current,
    operationalView: state.operationalView,
    sidebarOpen,
    sidebarPinned,
    setSidebarOpen,
    toggleSidebar,
    toggleSidebarPin,
    selectResearch,
    setResearchView,
    newResearch,
    closeResearch,
    renameResearch,
    openOperational,
    closeOperational,
    openBrowse,
    openSql,
    openAgent,
    startViewAuthor,
    setBrowseDraft,
    submitBrowse,
    openBrowseUrl,
    fetchBrowseUrl,
    selectBrowsePageTab,
    goBrowseBack,
    goBrowseForward,
    reloadBrowse,
    cancelBrowse,
    fillBrowseStarter,
    setSqlText,
    restoreSqlHistory,
    setSqlView,
    runSql,
    cancelSql,
    setAgentDraft,
    setAgentHarness,
    setAgentModel,
    addAgentContext,
    removeAgentContext,
    sendAgentPrompt,
    enqueueAgentPrompt,
    removeQueuedPrompt,
    editQueuedPrompt,
    dismissAgentBannerError,
    cancelAgentTurn,
    respondAgentPermission,
    updateAgentVisualSummary,
    toggleAgentCrawlWatch,
    focusOmnibox,
    registerBrowseInput,
  };

  const pollMs = crawlWatchOptions?.pollMs ?? CRAWL_POLL_INTERVAL_MS;
  const activeCrawls: { researchId: string; item: AgentCrawlStatusItem }[] = [];
  for (const research of state.researches) {
    const visible = state.operationalView === null && research.id === state.activeResearchId && research.view === "agent";
    for (const item of research.agent.items) {
      if (item.kind === "crawl-status" && item.state === "accepted" && item.crawlKey && (visible || item.watch === "watching")) {
        activeCrawls.push({ researchId: research.id, item });
      }
    }
  }

  return (
    <ResearchContext.Provider value={value}>
      {activeCrawls.map(({ researchId, item }) => (
        <CrawlWatcherEntry
          key={`${scope.generation}:${scope.networkId}:${researchId}:${item.id}:${item.watch}`}
          researchId={researchId}
          item={item}
          scope={scope}
          pollMs={pollMs}
          stallTimeoutMs={crawlWatchOptions?.stallTimeoutMs ?? INDEXING_STALL_TIMEOUT_MS}
          onSettled={handleCrawlSettled}
        />
      ))}
      {children}
    </ResearchContext.Provider>
  );
}

export function useOptionalResearch(): ResearchContextValue | null {
  return useContext(ResearchContext);
}

export function useResearch(): ResearchContextValue {
  const context = useContext(ResearchContext);
  if (!context) {
    throw new Error("useResearch must be used inside ResearchProvider");
  }
  return context;
}
