import {
  createContext,
  type ReactNode,
  type RefObject,
  useContext,
  useEffect,
  useEffectEvent,
  useReducer,
  useRef,
  useState,
} from "react";
import {
  type PageTab,
  currentEntry,
  detectUrlCandidate,
  goBack as stepBack,
  goForward as stepForward,
  isMissingHolderError,
} from "@/features/browse/history";
import { control, type Scope } from "@/lib/control";
import {
  type UtilityView,
  type WorkspaceTab,
  activeTab,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  createInitialTabsState,
  isBlankBrowseTab,
  tabsReducer,
} from "@/app/tabs-state";

export type TabsContextValue = {
  scope: Scope;
  tabs: WorkspaceTab[];
  activeId: string;
  active: WorkspaceTab;
  quickDraft: string;
  setQuickDraft: (value: string) => void;
  selectTab: (id: string) => void;
  closeTab: (id: string) => void;
  openBrowseTab: (initialInput?: string) => string;
  openSqlTab: (initialSql?: string) => string;
  convertBlankTabToSql: (tabId: string, initialSql?: string) => void;
  convertSqlTabToBrowse: (tabId: string) => void;
  openUtilityTab: (view: UtilityView) => void;
  focusOrOpenBrowseTab: () => void;
  focusOrOpenSqlTab: () => void;
  setBrowseDraft: (tabId: string, draft: string) => void;
  submitBrowse: (tabId: string, input: string) => void;
  openBrowseUrl: (tabId: string, url: string) => void;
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
  focusOmnibox: () => void;
  omniboxInputRef: RefObject<HTMLInputElement | null>;
  homeInputRef: RefObject<HTMLInputElement | null>;
};

const TabsContext = createContext<TabsContextValue | null>(null);

function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const element = target as { tagName?: string; isContentEditable?: boolean };
  const tag = element.tagName?.toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || Boolean(element.isContentEditable);
}

export function TabsProvider({ scope, children }: { scope: Scope; children: ReactNode }) {
  const [state, dispatch] = useReducer(tabsReducer, "tab-1", createInitialTabsState);
  const [quickDraft, setQuickDraft] = useState("");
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
  const omniboxInputRef = useRef<HTMLInputElement | null>(null);
  const homeInputRef = useRef<HTMLInputElement | null>(null);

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

  useEffect(
    () => () => {
      for (const controller of browseControllersRef.current.values()) controller.abort();
      for (const controller of sqlControllersRef.current.values()) controller.abort();
      browseControllersRef.current.clear();
      sqlControllersRef.current.clear();
    },
    [],
  );

  function runBrowseLookup(tabId: string, input: string) {
    const trimmed = input.trim();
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
        browseControllersRef.current.delete(tabId);
        if (reply.mode === "navigation") {
          if (reply.results.length > 0) {
            const hit = reply.results[0];
            dispatch({
              type: "browse-resolve",
              id: tabId,
              view: { kind: "page", input: trimmed, reply, hit },
              draft: hit.url,
            });
          } else {
            const targetUrl = reply.targetUrl ?? detectUrlCandidate(trimmed) ?? trimmed;
            dispatch({
              type: "browse-resolve",
              id: tabId,
              view: { kind: "uncaptured", input: trimmed, url: targetUrl, reply, networkDetail: null },
              draft: targetUrl,
            });
          }
        } else {
          dispatch({
            type: "browse-resolve",
            id: tabId,
            view: { kind: "results", input: trimmed, reply },
          });
        }
      },
      (error: unknown) => {
        if (controller.signal.aborted || browseRequestIdsRef.current.get(tabId) !== reqId) return;
        browseControllersRef.current.delete(tabId);
        const message = error instanceof Error ? error.message : String(error);
        const candidateUrl = isMissingHolderError(message) ? detectUrlCandidate(trimmed) : null;
        if (candidateUrl) {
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
        } else {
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
    abortBrowse(id);
    abortSql(id);
    browseRequestIdsRef.current.delete(id);
    sqlRequestIdsRef.current.delete(id);
    dispatch({ type: "close", id, replacementId: nextId() });
  }

  function openBrowseTab(initialInput?: string): string {
    const id = nextId();
    const trimmed = initialInput?.trim() ?? "";
    dispatch({ type: "open-browse", id, initialInput: trimmed || undefined });
    if (trimmed) {
      runBrowseLookup(id, trimmed);
    }
    return id;
  }

  function openSqlTab(initialSql?: string): string {
    const id = nextId();
    dispatch({ type: "open-sql", id, sql: initialSql });
    return id;
  }

  function convertBlankTabToSql(tabId: string, initialSql?: string) {
    abortBrowse(tabId);
    dispatch({ type: "convert-blank-to-sql", id: tabId, sql: initialSql });
  }

  function convertSqlTabToBrowse(tabId: string) {
    abortSql(tabId);
    dispatch({ type: "convert-sql-to-blank-browse", id: tabId });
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

  function setBrowseDraft(tabId: string, draft: string) {
    dispatch({ type: "browse-set-draft", id: tabId, draft });
  }

  function submitBrowse(tabId: string, raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) return;
    dispatch({ type: "browse-start-submit", id: tabId, input: trimmed });
    runBrowseLookup(tabId, trimmed);
  }

  function openBrowseUrl(tabId: string, url: string) {
    submitBrowse(tabId, url);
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
    dispatch({ type: "browse-start-loading", id });
    runBrowseLookup(id, entry.input);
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
    homeInputRef.current?.focus();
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
    dispatch({ type: "sql-toggle-inspector", id: tabId });
  }

  function focusOmnibox() {
    const current = activeTab(stateRef.current);
    const target = isBlankBrowseTab(current)
      ? homeInputRef.current ?? omniboxInputRef.current
      : omniboxInputRef.current ?? homeInputRef.current;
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
    }
  });

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const current = activeTab(state);

  const value: TabsContextValue = {
    scope,
    tabs: state.tabs,
    activeId: state.activeId,
    active: current,
    quickDraft,
    setQuickDraft,
    selectTab,
    closeTab,
    openBrowseTab,
    openSqlTab,
    convertBlankTabToSql,
    convertSqlTabToBrowse,
    openUtilityTab,
    focusOrOpenBrowseTab,
    focusOrOpenSqlTab,
    setBrowseDraft,
    submitBrowse,
    openBrowseUrl,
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
    focusOmnibox,
    omniboxInputRef,
    homeInputRef,
  };

  return <TabsContext.Provider value={value}>{children}</TabsContext.Provider>;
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
