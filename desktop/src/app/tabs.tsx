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
} from "react";
import { agentBridge } from "@/features/agent/bridge";
import {
  CRAWL_POLL_INTERVAL_MS,
  type CrawlWatchOptions,
  INDEXING_STALL_TIMEOUT_MS,
  crawlStatusQueryKey,
  formatCrawlWakeupPrompt,
  formatCrawlWakeupSummary,
  isCrawlActiveStatus,
  isCrawlTerminal,
} from "@/features/agent/crawl-watch";
import {
  type AgentContextChip,
  type AgentCrawlStatusItem,
  type VisualResolvedSummary,
  formatPromptWithContexts,
  isViewMutationTool,
  saveLastHarnessId,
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
import { control, type CrawlStatus, type Scope } from "@/lib/control";
import {
  type UtilityView,
  type WorkspaceTab,
  activeTab,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  createInitialTabsState,
  saveSqlInspectorOpen,
  tabsReducer,
} from "@/app/tabs-state";

export type TabsContextValue = {
  scope: Scope;
  browseFetchOptions?: BrowseFetchOptions;
  tabs: WorkspaceTab[];
  activeId: string;
  active: WorkspaceTab;
  selectTab: (id: string) => void;
  closeTab: (id: string) => void;
  openBrowseTab: (initialInput?: string, options?: { autoFetch?: boolean }) => string;
  openSqlTab: (initialSql?: string) => string;
  openAgentTab: (options?: {
    contexts?: AgentContextChip[];
    fromStartPage?: boolean;
    draft?: string;
  }) => string;
  convertBlankTabToSql: (tabId: string, initialSql?: string) => void;
  convertBlankTabToAgent: (tabId: string) => void;
  convertSqlTabToBrowse: (tabId: string) => void;
  convertSqlTabToAgent: (tabId: string) => void;
  convertAgentTabToBrowse: (tabId: string) => void;
  convertAgentTabToSql: (tabId: string) => void;
  openUtilityTab: (view: UtilityView) => void;
  focusOrOpenBrowseTab: () => void;
  focusOrOpenSqlTab: () => void;
  focusOrOpenAgentTab: () => void;
  setBrowseDraft: (tabId: string, draft: string) => void;
  submitBrowse: (tabId: string, input: string) => void;
  openBrowseUrl: (tabId: string, url: string) => void;
  fetchBrowseUrl: (tabId: string, url: string) => void;
  selectBrowsePageTab: (tabId: string, tab: PageTab) => void;
  goBrowseBack: (tabId?: string) => void;
  goBrowseForward: (tabId?: string) => void;
  reloadBrowse: (tabId?: string) => void;
  cancelBrowse: (tabId?: string) => void;
  goBrowseHome: (tabId?: string) => void;
  fillBrowseStarter: (tabId: string, chip: string) => void;
  setSqlText: (tabId: string, sql: string) => void;
  runSql: (tabId: string, sqlOverride?: string) => void;
  cancelSql: (tabId: string) => void;
  clearSql: (tabId: string) => void;
  toggleSqlInspector: (tabId: string) => void;
  setAgentDraft: (tabId: string, draft: string) => void;
  setAgentHarness: (tabId: string, harnessId: string | null) => void;
  addAgentContext: (tabId: string, context: AgentContextChip) => void;
  removeAgentContext: (tabId: string, contextId: string) => void;
  sendAgentPrompt: (tabId: string, promptText?: string, harnessOverride?: string | null) => Promise<void>;
  enqueueAgentPrompt: (tabId: string, promptText?: string, contextsOverride?: AgentContextChip[]) => void;
  removeQueuedPrompt: (tabId: string, queueId: string) => void;
  editQueuedPrompt: (tabId: string, queueId: string) => void;
  dismissAgentBannerError: (tabId: string) => void;
  cancelAgentTurn: (tabId: string) => Promise<void>;
  respondAgentPermission: (
    tabId: string,
    requestId: string,
    allow: boolean,
    expectedSessionId?: string | null,
  ) => Promise<void>;
  updateAgentVisualSummary: (tabId: string, itemId: string, summary: VisualResolvedSummary) => void;
  toggleAgentCrawlWatch: (tabId: string, itemId: string) => void;
  focusOmnibox: () => void;
  registerBrowseInput: (tabId: string, input: HTMLInputElement | null) => void;
};

const TabsContext = createContext<TabsContextValue | null>(null);

function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const element = target as { tagName?: string; isContentEditable?: boolean };
  const tag = element.tagName?.toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || Boolean(element.isContentEditable);
}

function CrawlWatcherEntry({
  tabId,
  item,
  scope,
  pollMs,
  stallTimeoutMs,
  onSettled,
}: {
  tabId: string;
  item: AgentCrawlStatusItem;
  scope: Scope;
  pollMs: number;
  stallTimeoutMs: number;
  onSettled: (tabId: string, itemId: string, crawlKey: string, status: CrawlStatus, stalledIndexing: boolean) => void;
}) {
  const crawlKey = item.crawlKey!;
  const settledRef = useRef(false);
  const stallRef = useRef<{ awaiting: number; ready: number; since: number } | null>(null);
  const emitSettled = useEffectEvent(onSettled);

  const statusQuery = useQuery({
    queryKey: crawlStatusQueryKey(scope, crawlKey),
    queryFn: () => control.crawlStatus(scope, crawlKey),
    enabled: item.state === "accepted" && Boolean(crawlKey),
    networkMode: "always",
    retry: false,
    refetchInterval: (query) => {
      if (settledRef.current) return false;
      const data = query.state.data;
      if (!data) return pollMs;
      return isCrawlActiveStatus(data) ? pollMs : false;
    },
  });

  useEffect(() => {
    const data = statusQuery.data;
    if (!data || settledRef.current || item.state !== "accepted") return;

    if (isCrawlTerminal(data) && data.awaiting_indexing === 0) {
      settledRef.current = true;
      emitSettled(tabId, item.id, crawlKey, data, false);
      return;
    }

    if (isCrawlTerminal(data) && data.awaiting_indexing > 0) {
      const now = Date.now();
      const prev = stallRef.current;
      const stall =
        !prev || prev.awaiting !== data.awaiting_indexing || prev.ready !== data.ready_captures
          ? { awaiting: data.awaiting_indexing, ready: data.ready_captures, since: now }
          : prev;
      stallRef.current = stall;
      const remaining = Math.max(0, stallTimeoutMs - (now - stall.since));
      const timer = window.setTimeout(() => {
        if (settledRef.current) return;
        settledRef.current = true;
        emitSettled(tabId, item.id, crawlKey, data, true);
      }, remaining);
      return () => window.clearTimeout(timer);
    }

    stallRef.current = null;
  }, [statusQuery.data, item.id, item.state, tabId, crawlKey, stallTimeoutMs]);

  return null;
}

export function TabsProvider({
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
  const [state, dispatch] = useReducer(tabsReducer, "tab-1", createInitialTabsState);
  const stateRef = useRef(state);
  stateRef.current = state;

  const idSeqRef = useRef(1);
  const nextId = () => {
    idSeqRef.current += 1;
    return `tab-${idSeqRef.current}`;
  };

  const browseControllersRef = useRef<Map<string, AbortController>>(new Map());
  const browseRequestIdsRef = useRef<Map<string, number>>(new Map());
  const sqlControllersRef = useRef<Map<string, AbortController>>(new Map());
  const sqlRequestIdsRef = useRef<Map<string, number>>(new Map());
  const agentSessionsRef = useRef<Map<string, string>>(new Map());
  const closedTabsRef = useRef<Set<string>>(new Set());
  const browseInputsRef = useRef<Map<string, HTMLInputElement>>(new Map());

  const registerBrowseInput = useCallback((tabId: string, input: HTMLInputElement | null) => {
    if (input) {
      browseInputsRef.current.set(tabId, input);
    } else {
      browseInputsRef.current.delete(tabId);
    }
  }, []);

  function closeAgentSessionForTab(tabId: string) {
    const sessionId = agentSessionsRef.current.get(tabId);
    agentSessionsRef.current.delete(tabId);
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

  function abortBrowse(tabId: string) {
    browseControllersRef.current.get(tabId)?.abort();
    browseControllersRef.current.delete(tabId);
    browseRequestIdsRef.current.set(tabId, (browseRequestIdsRef.current.get(tabId) ?? 0) + 1);
  }

  function abortSql(tabId: string) {
    sqlControllersRef.current.get(tabId)?.abort();
    sqlControllersRef.current.delete(tabId);
    sqlRequestIdsRef.current.set(tabId, (sqlRequestIdsRef.current.get(tabId) ?? 0) + 1);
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
        if (envelope.event.type === "toolCallUpdate") {
          const event = envelope.event;
          const status = (event.status ?? "").toLowerCase();
          if (status === "completed" || status === "complete" || status === "done") {
            let isViewMutation = isViewMutationTool(event.name);
            if (!isViewMutation) {
              const tab = stateRef.current.tabs.find((entry) => entry.id === envelope.tabId);
              if (tab?.kind === "agent") {
                const existing = tab.items.find(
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
      closeAllAgentSessions();
    },
    [scope.generation, scope.networkId],
  );

  useEffect(
    () => () => {
      for (const controller of browseControllersRef.current.values()) controller.abort();
      for (const controller of sqlControllersRef.current.values()) controller.abort();
      browseControllersRef.current.clear();
      sqlControllersRef.current.clear();
      closeAllAgentSessions();
    },
    [],
  );

  async function runBrowseFetch(
    tabId: string,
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
        if (controller.signal.aborted || browseRequestIdsRef.current.get(tabId) !== reqId) return;
        dispatch({ type: "browse-start-fetch", id: tabId, input, url: targetUrl, phase, startedAt });
      },
      browseFetchOptions,
    );
    if (controller.signal.aborted || browseRequestIdsRef.current.get(tabId) !== reqId) return;
    browseControllersRef.current.delete(tabId);
    if (outcome.kind === "aborted") return;
    if (outcome.kind === "found") {
      dispatch({
        type: "browse-resolve",
        id: tabId,
        view: { kind: "page", input, reply: outcome.reply, hit: outcome.hit },
        draft: outcome.hit.url,
      });
      return;
    }
    if (outcome.kind === "timeout") {
      dispatch({
        type: "browse-resolve",
        id: tabId,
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
      id: tabId,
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

  function runBrowseLookup(tabId: string, input: string, options?: { autoFetch?: boolean }) {
    const trimmed = input.trim();
    const autoFetch = options?.autoFetch ?? false;
    abortBrowse(tabId);
    const reqId = browseRequestIdsRef.current.get(tabId) ?? 1;
    if (!trimmed) {
      dispatch({ type: "browse-resolve", id: tabId, view: { kind: "landing" } });
      return;
    }

    const controller = new AbortController();
    browseControllersRef.current.set(tabId, controller);

    control.query(trimmed, controller.signal, scope).then(
      (reply) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(tabId) !== reqId) return;
        if (reply.mode === "navigation") {
          if (reply.results.length > 0) {
            browseControllersRef.current.delete(tabId);
            const hit = reply.results[0];
            dispatch({
              type: "browse-resolve",
              id: tabId,
              view: { kind: "page", input: trimmed, reply, hit },
              draft: hit.url,
            });
          } else {
            const targetUrl = reply.targetUrl ?? detectUrlCandidate(trimmed) ?? trimmed;
            if (autoFetch) {
              void runBrowseFetch(tabId, trimmed, targetUrl, controller, reqId);
            } else {
              browseControllersRef.current.delete(tabId);
              dispatch({
                type: "browse-resolve",
                id: tabId,
                view: { kind: "uncaptured", input: trimmed, url: targetUrl, reply, networkDetail: null },
                draft: targetUrl,
              });
            }
          }
        } else {
          browseControllersRef.current.delete(tabId);
          dispatch({
            type: "browse-resolve",
            id: tabId,
            view: { kind: "results", input: trimmed, reply },
          });
        }
      },
      (error: unknown) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(tabId) !== reqId) return;
        const message = error instanceof Error ? error.message : String(error);
        const candidateUrl = isMissingHolderError(message) ? detectUrlCandidate(trimmed) : null;
        if (candidateUrl) {
          if (autoFetch) {
            void runBrowseFetch(tabId, trimmed, candidateUrl, controller, reqId);
          } else {
            browseControllersRef.current.delete(tabId);
            dispatch({
              type: "browse-resolve",
              id: tabId,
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
          browseControllersRef.current.delete(tabId);
          dispatch({
            type: "browse-resolve",
            id: tabId,
            view: { kind: "error", input: trimmed, message },
          });
        }
      },
    );
  }

  function selectTab(id: string) {
    dispatch({ type: "select", id });
  }

  function closeTab(id: string) {
    closedTabsRef.current.add(id);
    abortBrowse(id);
    abortSql(id);
    closeAgentSessionForTab(id);
    browseRequestIdsRef.current.delete(id);
    sqlRequestIdsRef.current.delete(id);
    browseInputsRef.current.delete(id);
    dispatch({ type: "close", id, replacementId: nextId() });
  }

  function openBrowseTab(initialInput?: string, options?: { autoFetch?: boolean }): string {
    const id = nextId();
    const trimmed = initialInput?.trim() ?? "";
    dispatch({ type: "open-browse", id, initialInput: trimmed || undefined });
    if (trimmed) {
      runBrowseLookup(id, trimmed, { autoFetch: options?.autoFetch ?? false });
    }
    return id;
  }

  function openSqlTab(initialSql?: string): string {
    const id = nextId();
    dispatch({ type: "open-sql", id, sql: initialSql });
    return id;
  }

  function openAgentTab(options?: {
    contexts?: AgentContextChip[];
    fromStartPage?: boolean;
    draft?: string;
  }): string {
    const id = nextId();
    dispatch({
      type: "open-agent",
      id,
      contexts: options?.contexts,
      fromStartPage: options?.fromStartPage,
      draft: options?.draft,
    });
    return id;
  }

  function convertBlankTabToSql(tabId: string, initialSql?: string) {
    abortBrowse(tabId);
    dispatch({ type: "convert-blank-to-sql", id: tabId, sql: initialSql });
  }

  function convertBlankTabToAgent(tabId: string) {
    abortBrowse(tabId);
    dispatch({ type: "convert-blank-to-agent", id: tabId });
  }

  function convertSqlTabToBrowse(tabId: string) {
    abortSql(tabId);
    dispatch({ type: "convert-sql-to-blank-browse", id: tabId });
  }

  function convertSqlTabToAgent(tabId: string) {
    abortSql(tabId);
    dispatch({ type: "convert-sql-to-agent", id: tabId });
  }

  function convertAgentTabToBrowse(tabId: string) {
    closeAgentSessionForTab(tabId);
    dispatch({ type: "convert-agent-to-blank-browse", id: tabId });
  }

  function convertAgentTabToSql(tabId: string) {
    closeAgentSessionForTab(tabId);
    dispatch({ type: "convert-agent-to-sql", id: tabId });
  }

  function openUtilityTab(view: UtilityView) {
    dispatch({ type: "open-utility", id: nextId(), view });
  }

  function focusOrOpenBrowseTab() {
    dispatch({ type: "focus-or-open-browse", id: nextId() });
  }

  function focusOrOpenSqlTab() {
    dispatch({ type: "focus-or-open-sql", id: nextId() });
  }

  function focusOrOpenAgentTab() {
    dispatch({ type: "focus-or-open-agent", id: nextId() });
  }

  function setBrowseDraft(tabId: string, draft: string) {
    dispatch({ type: "browse-set-draft", id: tabId, draft });
  }

  function submitBrowse(tabId: string, raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) return;
    dispatch({ type: "browse-start-submit", id: tabId, input: trimmed });
    runBrowseLookup(tabId, trimmed, { autoFetch: true });
  }

  function openBrowseUrl(tabId: string, url: string) {
    submitBrowse(tabId, url);
  }

  function fetchBrowseUrl(tabId: string, url: string) {
    const trimmed = url.trim();
    if (!trimmed) return;
    abortBrowse(tabId);
    const reqId = browseRequestIdsRef.current.get(tabId) ?? 1;
    const controller = new AbortController();
    browseControllersRef.current.set(tabId, controller);
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    const input = (found?.kind === "browse" ? currentEntry(found.history)?.input : null) ?? trimmed;
    void runBrowseFetch(tabId, input, trimmed, controller, reqId);
  }

  function selectBrowsePageTab(tabId: string, tab: PageTab) {
    dispatch({ type: "browse-select-page-tab", id: tabId, tab });
  }

  function resolveBrowseId(tabId?: string): string | null {
    const id = tabId ?? activeTab(stateRef.current).id;
    const found = stateRef.current.tabs.find((tab) => tab.id === id);
    return found?.kind === "browse" ? found.id : null;
  }

  function goBrowseBack(tabId?: string) {
    const id = resolveBrowseId(tabId);
    if (!id) return;
    const found = stateRef.current.tabs.find((tab) => tab.id === id);
    if (!found || found.kind !== "browse" || !canBrowseBack(found)) return;
    const nextHistory = stepBack(found.history);
    const entry = currentEntry(nextHistory);
    dispatch({ type: "browse-go-back", id });
    if (entry) {
      runBrowseLookup(id, entry.input);
    }
  }

  function goBrowseForward(tabId?: string) {
    const id = resolveBrowseId(tabId);
    if (!id) return;
    const found = stateRef.current.tabs.find((tab) => tab.id === id);
    if (!found || found.kind !== "browse" || !canBrowseForward(found)) return;
    const nextHistory = stepForward(found.history);
    const entry = currentEntry(nextHistory);
    dispatch({ type: "browse-go-forward", id });
    if (entry) {
      runBrowseLookup(id, entry.input);
    }
  }

  function reloadBrowse(tabId?: string) {
    const id = resolveBrowseId(tabId);
    if (!id) return;
    const found = stateRef.current.tabs.find((tab) => tab.id === id);
    if (!found || found.kind !== "browse" || !canBrowseReload(found)) return;
    const entry = currentEntry(found.history);
    if (!entry) return;
    const autoFetch = found.view.kind === "error" && Boolean(found.view.autoFetch);
    dispatch({ type: "browse-start-loading", id });
    runBrowseLookup(id, entry.input, { autoFetch });
  }

  function cancelBrowse(tabId?: string) {
    const id = resolveBrowseId(tabId);
    if (!id) return;
    abortBrowse(id);
    dispatch({ type: "browse-cancel", id });
  }

  function goBrowseHome(tabId?: string) {
    const id = resolveBrowseId(tabId);
    if (!id) return;
    abortBrowse(id);
    dispatch({ type: "browse-go-home", id });
  }

  function fillBrowseStarter(tabId: string, chip: string) {
    dispatch({ type: "browse-set-draft", id: tabId, draft: chip });
    browseInputsRef.current.get(tabId)?.focus();
  }

  function setSqlText(tabId: string, sql: string) {
    dispatch({ type: "sql-set-text", id: tabId, sql });
  }

  function runSql(tabId: string, sqlOverride?: string) {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "sql") return;
    if (found.run.status === "running") return;
    const sql = sqlOverride ?? found.sql;
    if (sql.trim() === "") return;

    abortSql(tabId);
    const reqId = sqlRequestIdsRef.current.get(tabId) ?? 1;
    const controller = new AbortController();
    sqlControllersRef.current.set(tabId, controller);
    dispatch({ type: "sql-set-run", id: tabId, run: { status: "running", id: reqId, startedAt: Date.now() } });

    control.sql(sql, controller.signal, scope).then(
      (result) => {
        if (controller.signal.aborted || sqlRequestIdsRef.current.get(tabId) !== reqId) return;
        sqlControllersRef.current.delete(tabId);
        dispatch({ type: "sql-set-run", id: tabId, run: { status: "done", id: reqId, result } });
      },
      (error: unknown) => {
        if (controller.signal.aborted || sqlRequestIdsRef.current.get(tabId) !== reqId) return;
        sqlControllersRef.current.delete(tabId);
        dispatch({
          type: "sql-set-run",
          id: tabId,
          run: { status: "failed", id: reqId, message: error instanceof Error ? error.message : String(error) },
        });
      },
    );
  }

  function cancelSql(tabId: string) {
    abortSql(tabId);
    dispatch({ type: "sql-set-run", id: tabId, run: { status: "idle" } });
  }

  function clearSql(tabId: string) {
    cancelSql(tabId);
  }

  function toggleSqlInspector(tabId: string) {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (found?.kind === "sql") {
      saveSqlInspectorOpen(!found.inspectorOpen);
    }
    dispatch({ type: "sql-toggle-inspector", id: tabId });
  }

  function setAgentDraft(tabId: string, draft: string) {
    dispatch({ type: "agent-set-draft", id: tabId, draft });
  }

  function setAgentHarness(tabId: string, harnessId: string | null) {
    if (harnessId) saveLastHarnessId(harnessId);
    dispatch({ type: "agent-set-harness", id: tabId, harnessId });
  }

  function addAgentContext(tabId: string, context: AgentContextChip) {
    dispatch({ type: "agent-add-context", id: tabId, context });
  }

  function removeAgentContext(tabId: string, contextId: string) {
    dispatch({ type: "agent-remove-context", id: tabId, contextId });
  }

  function enqueueAgentPrompt(tabId: string, promptText?: string, contextsOverride?: AgentContextChip[]) {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "agent") return;
    const text = (promptText ?? found.draft).trim();
    if (!text) return;
    dispatch({
      type: "agent-enqueue-prompt",
      id: tabId,
      text,
      contexts: contextsOverride ? [...contextsOverride] : [...found.contexts],
    });
  }

  function removeQueuedPrompt(tabId: string, queueId: string) {
    dispatch({ type: "agent-remove-queued-prompt", id: tabId, queueId });
  }

  function editQueuedPrompt(tabId: string, queueId: string) {
    dispatch({ type: "agent-edit-queued-prompt", id: tabId, queueId });
  }

  function dismissAgentBannerError(tabId: string) {
    dispatch({ type: "agent-dismiss-error", id: tabId });
  }

  async function deliverAgentPrompt(
    tabId: string,
    text: string,
    attached: AgentContextChip[],
    existingSessionId: string | null,
    harnessOverride: string | null,
  ): Promise<void> {
    let sessionId = existingSessionId;
    if (!sessionId) {
      try {
        const started = await agentBridge.startSession({
          tabId,
          generation: scope.generation,
          networkId: scope.networkId,
          harnessOverride,
        });
        if (closedTabsRef.current.has(tabId)) {
          void agentBridge.closeSession(started).catch(() => {});
          return;
        }
        sessionId = started;
        agentSessionsRef.current.set(tabId, started);
        dispatch({ type: "agent-session-started", id: tabId, sessionId: started });
      } catch (error: unknown) {
        if (closedTabsRef.current.has(tabId)) return;
        dispatch({
          type: "agent-session-error",
          id: tabId,
          message: error instanceof Error ? error.message : String(error),
        });
        return;
      }
    }

    const fullPrompt = formatPromptWithContexts(text, attached);
    try {
      await agentBridge.prompt(sessionId, fullPrompt);
    } catch (error: unknown) {
      if (closedTabsRef.current.has(tabId)) return;
      dispatch({
        type: "agent-session-error",
        id: tabId,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function sendAgentPrompt(
    tabId: string,
    promptText?: string,
    harnessOverride?: string | null,
  ): Promise<void> {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "agent") return;
    if (found.sessionStatus === "starting" || found.sessionStatus === "streaming") return;

    const text = (promptText ?? found.draft).trim();
    if (!text) return;

    const attached = [...found.contexts];
    const existingSessionId = found.sessionId ?? agentSessionsRef.current.get(tabId) ?? null;
    const needsSession = existingSessionId === null;

    const effectiveHarness = harnessOverride ?? found.harnessId ?? null;
    if (effectiveHarness) saveLastHarnessId(effectiveHarness);

    dispatch({
      type: "agent-start-turn",
      id: tabId,
      text,
      contexts: attached,
      startingSession: needsSession,
    });

    await deliverAgentPrompt(tabId, text, attached, existingSessionId, effectiveHarness);
  }

  const dispatchNextQueuedPrompt = useEffectEvent((tabId: string) => {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "agent") return;
    if (found.sessionStatus !== "ready" || found.lastTurnOutcome !== "completed") return;
    const next = found.queuedPrompts[0];
    if (!next) return;
    const existingSessionId = found.sessionId ?? agentSessionsRef.current.get(tabId) ?? null;
    const needsSession = existingSessionId === null;
    dispatch({
      type: "agent-start-queued-turn",
      id: tabId,
      queueId: next.id,
      startingSession: needsSession,
    });
    void deliverAgentPrompt(tabId, next.text, [...next.contexts], existingSessionId, found.harnessId ?? null);
  });

  useEffect(() => {
    for (const tab of state.tabs) {
      if (
        tab.kind === "agent" &&
        tab.sessionStatus === "ready" &&
        tab.lastTurnOutcome === "completed" &&
        tab.queuedPrompts.length > 0
      ) {
        dispatchNextQueuedPrompt(tab.id);
      }
    }
  }, [state.tabs]);

  async function cancelAgentTurn(tabId: string): Promise<void> {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    const sessionId =
      (found?.kind === "agent" ? found.sessionId : null) ?? agentSessionsRef.current.get(tabId) ?? null;
    dispatch({ type: "agent-cancel-turn", id: tabId });
    if (!sessionId) return;
    try {
      await agentBridge.cancelTurn(sessionId);
    } catch (error: unknown) {
      dispatch({
        type: "agent-session-error",
        id: tabId,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }

  async function respondAgentPermission(
    tabId: string,
    requestId: string,
    allow: boolean,
    expectedSessionId?: string | null,
  ): Promise<void> {
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "agent") return;
    const sessionId = found.sessionId ?? agentSessionsRef.current.get(tabId) ?? null;
    if (!sessionId) return;
    if (expectedSessionId !== undefined && expectedSessionId !== null && expectedSessionId !== sessionId) return;
    const matching = found.items.find(
      (item): item is Extract<typeof item, { kind: "crawl-approval" | "view-approval" }> =>
        (item.kind === "crawl-approval" || item.kind === "view-approval") &&
        item.requestId === requestId &&
        item.decision === "pending" &&
        (item.sessionId == null || item.sessionId === sessionId),
    );
    if (!matching) return;
    const matchSessionId = matching.sessionId ?? null;
    dispatch({
      type: "agent-permission-state",
      id: tabId,
      requestId,
      sessionId: matchSessionId,
      decision: allow ? "approving" : "declining",
    });
    try {
      await agentBridge.respondPermission(sessionId, requestId, allow);
      const latest = stateRef.current.tabs.find((tab) => tab.id === tabId);
      const latestSessionId =
        (latest?.kind === "agent" ? latest.sessionId : null) ?? agentSessionsRef.current.get(tabId) ?? null;
      if (latestSessionId !== sessionId) return;
      dispatch({
        type: "agent-permission-state",
        id: tabId,
        requestId,
        sessionId: matchSessionId,
        decision: allow ? "approved" : "declined",
      });
    } catch (error: unknown) {
      const latest = stateRef.current.tabs.find((tab) => tab.id === tabId);
      const latestSessionId =
        (latest?.kind === "agent" ? latest.sessionId : null) ?? agentSessionsRef.current.get(tabId) ?? null;
      if (latestSessionId !== sessionId) return;
      dispatch({
        type: "agent-permission-state",
        id: tabId,
        requestId,
        sessionId: matchSessionId,
        decision: "pending",
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }

  function updateAgentVisualSummary(tabId: string, itemId: string, summary: VisualResolvedSummary) {
    dispatch({ type: "agent-visual-resolved", id: tabId, itemId, summary });
  }

  function toggleAgentCrawlWatch(tabId: string, itemId: string) {
    dispatch({ type: "agent-toggle-crawl-watch", id: tabId, itemId });
  }

  function handleCrawlSettled(
    tabId: string,
    itemId: string,
    crawlKey: string,
    status: CrawlStatus,
    stalledIndexing: boolean,
  ) {
    if (closedTabsRef.current.has(tabId)) return;
    const found = stateRef.current.tabs.find((tab) => tab.id === tabId);
    if (!found || found.kind !== "agent") return;
    const item = found.items.find(
      (entry): entry is AgentCrawlStatusItem => entry.kind === "crawl-status" && entry.id === itemId,
    );
    if (!item || item.state !== "accepted") return;

    const shouldWake = item.watch === "watching";
    dispatch({
      type: "agent-settle-crawl",
      id: tabId,
      itemId,
      captured: status.captures,
      capped: status.state === "LimitReached",
    });

    if (!shouldWake || found.sessionStatus === "closed") return;
    const existingSessionId = found.sessionId ?? agentSessionsRef.current.get(tabId) ?? null;
    if (!existingSessionId) return;

    const promptText = formatCrawlWakeupPrompt(crawlKey, status, stalledIndexing);
    const summary = formatCrawlWakeupSummary(crawlKey, status, stalledIndexing);

    if (found.sessionStatus === "starting" || found.sessionStatus === "streaming") {
      dispatch({
        type: "agent-enqueue-crawl-wakeup",
        id: tabId,
        crawlKey,
        summary,
        text: promptText,
      });
      return;
    }

    dispatch({
      type: "agent-start-crawl-wakeup",
      id: tabId,
      crawlKey,
      summary,
      startingSession: false,
    });
    void deliverAgentPrompt(tabId, promptText, [], existingSessionId, found.harnessId ?? null);
  }

  function focusOmnibox() {
    const current = activeTab(stateRef.current);
    if (current.kind !== "browse") {
      openBrowseTab();
      return;
    }
    const target = browseInputsRef.current.get(current.id);
    target?.focus();
    target?.select();
  }

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if (event.ctrlKey && !event.metaKey && !event.altKey && event.key === "Tab") {
      const currentTabs = stateRef.current.tabs;
      if (currentTabs.length > 1) {
        event.preventDefault();
        const index = currentTabs.findIndex((tab) => tab.id === stateRef.current.activeId);
        const delta = event.shiftKey ? -1 : 1;
        const next = currentTabs[(index + delta + currentTabs.length) % currentTabs.length];
        selectTab(next.id);
      }
      return;
    }

    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();

    if (mod && !event.shiftKey && !event.altKey && key === "t") {
      event.preventDefault();
      openBrowseTab();
      return;
    }
    if (mod && !event.shiftKey && !event.altKey && key === "w") {
      event.preventDefault();
      closeTab(activeTab(stateRef.current).id);
      return;
    }
    if (mod && !event.shiftKey && !event.altKey && key === "l") {
      event.preventDefault();
      focusOmnibox();
      return;
    }

    const current = activeTab(stateRef.current);
    if (current.kind === "browse") {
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
      if (event.key === "Escape" && current.loading) {
        event.preventDefault();
        cancelBrowse(current.id);
        return;
      }
    }

    if (current.kind === "sql" && event.key === "Escape" && current.run.status === "running") {
      event.preventDefault();
      cancelSql(current.id);
      return;
    }

    if (
      !event.defaultPrevented &&
      current.kind === "agent" &&
      event.key === "Escape" &&
      (current.sessionStatus === "starting" || current.sessionStatus === "streaming")
    ) {
      event.preventDefault();
      void cancelAgentTurn(current.id);
    }
  });

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const current = activeTab(state);

  const value: TabsContextValue = {
    scope,
    browseFetchOptions,
    tabs: state.tabs,
    activeId: state.activeId,
    active: current,
    selectTab,
    closeTab,
    openBrowseTab,
    openSqlTab,
    openAgentTab,
    convertBlankTabToSql,
    convertBlankTabToAgent,
    convertSqlTabToBrowse,
    convertSqlTabToAgent,
    convertAgentTabToBrowse,
    convertAgentTabToSql,
    openUtilityTab,
    focusOrOpenBrowseTab,
    focusOrOpenSqlTab,
    focusOrOpenAgentTab,
    setBrowseDraft,
    submitBrowse,
    openBrowseUrl,
    fetchBrowseUrl,
    selectBrowsePageTab,
    goBrowseBack,
    goBrowseForward,
    reloadBrowse,
    cancelBrowse,
    goBrowseHome,
    fillBrowseStarter,
    setSqlText,
    runSql,
    cancelSql,
    clearSql,
    toggleSqlInspector,
    setAgentDraft,
    setAgentHarness,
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
  const stallTimeoutMs = crawlWatchOptions?.stallTimeoutMs ?? INDEXING_STALL_TIMEOUT_MS;
  const activeCrawls: { tabId: string; item: AgentCrawlStatusItem }[] = [];
  for (const tab of state.tabs) {
    if (tab.kind !== "agent") continue;
    for (const item of tab.items) {
      if (item.kind === "crawl-status" && item.state === "accepted" && item.crawlKey) {
        activeCrawls.push({ tabId: tab.id, item });
      }
    }
  }

  return (
    <TabsContext.Provider value={value}>
      {activeCrawls.map(({ tabId, item }) => (
        <CrawlWatcherEntry
          key={`${scope.generation}:${scope.networkId}:${tabId}:${item.id}`}
          tabId={tabId}
          item={item}
          scope={scope}
          pollMs={pollMs}
          stallTimeoutMs={stallTimeoutMs}
          onSettled={handleCrawlSettled}
        />
      ))}
      {children}
    </TabsContext.Provider>
  );
}

export function useOptionalTabs(): TabsContextValue | null {
  return useContext(TabsContext);
}

export function useTabs(): TabsContextValue {
  const context = useContext(TabsContext);
  if (!context) {
    throw new Error("useTabs must be used inside TabsProvider");
  }
  return context;
}
