import { useNavigate, useRouterState } from "@tanstack/react-router";
import { createContext, type ReactNode, type RefObject, useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { control, type OmniboxHit, type OmniboxReply, type Scope } from "@/lib/control";
import { useMenuEvents } from "@/lib/native";
import {
  EMPTY_HISTORY,
  type HistoryEntry,
  type HistoryState,
  type PageTab,
  canBack,
  canForward,
  currentEntry,
  detectUrlCandidate,
  goBack as stepBack,
  goForward as stepForward,
  isMissingHolderError,
  pushHistory,
  setHistoryTab,
} from "./history";

export type BrowseView =
  | { kind: "landing" }
  | { kind: "error"; input: string; message: string }
  | { kind: "results"; input: string; reply: OmniboxReply }
  | { kind: "uncaptured"; input: string; url: string; reply: OmniboxReply | null; networkDetail: string | null }
  | { kind: "page"; input: string; reply: OmniboxReply; hit: OmniboxHit };

export type BrowseContextValue = {
  scope: Scope;
  history: HistoryState;
  current: HistoryEntry | null;
  draft: string;
  setDraft: (value: string) => void;
  tab: PageTab;
  selectTab: (tab: PageTab) => void;
  loading: boolean;
  view: BrowseView;
  isBrowseRoute: boolean;
  isHome: boolean;
  canBack: boolean;
  canForward: boolean;
  canReload: boolean;
  submit: (input: string) => void;
  openUrl: (url: string) => void;
  goHome: () => void;
  goBack: () => void;
  goForward: () => void;
  reload: () => void;
  cancel: () => void;
  focusOmnibox: () => void;
  fillStarter: (chip: string) => void;
  omniboxInputRef: RefObject<HTMLInputElement | null>;
  homeInputRef: RefObject<HTMLInputElement | null>;
};

const BrowseContext = createContext<BrowseContextValue | null>(null);

function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const element = target as { tagName?: string; isContentEditable?: boolean };
  const tag = element.tagName?.toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || Boolean(element.isContentEditable);
}

export function BrowseProvider({ scope, children }: { scope: Scope; children: ReactNode }) {
  const isBrowseRoute = useRouterState({ select: (state) => state.location.pathname === "/browse" });
  const navigate = useNavigate();
  const [history, setHistory] = useState<HistoryState>(EMPTY_HISTORY);
  const [draft, setDraft] = useState("");
  const [tab, setTab] = useState<PageTab>("content");
  const [loading, setLoading] = useState(false);
  const [view, setView] = useState<BrowseView>({ kind: "landing" });
  const omniboxInputRef = useRef<HTMLInputElement | null>(null);
  const homeInputRef = useRef<HTMLInputElement | null>(null);
  const controllerRef = useRef<AbortController | null>(null);
  const requestIdRef = useRef(0);

  const current = currentEntry(history);
  const isHome = isBrowseRoute && current === null && !loading;

  function abortActive() {
    controllerRef.current?.abort();
    controllerRef.current = null;
  }

  useEffect(
    () => () => {
      abortActive();
      requestIdRef.current += 1;
    },
    [],
  );

  function runLookup(input: string) {
    const trimmed = input.trim();
    abortActive();
    const id = ++requestIdRef.current;
    if (!trimmed) {
      setLoading(false);
      setView({ kind: "landing" });
      return;
    }

    const controller = new AbortController();
    controllerRef.current = controller;
    setLoading(true);

    control.query(trimmed, controller.signal, scope).then(
      (reply) => {
        if (controller.signal.aborted || requestIdRef.current !== id) return;
        controllerRef.current = null;
        setLoading(false);
        if (reply.mode === "navigation") {
          if (reply.results.length > 0) {
            const hit = reply.results[0];
            setDraft(hit.url);
            setView({ kind: "page", input: trimmed, reply, hit });
          } else {
            const targetUrl = reply.targetUrl ?? detectUrlCandidate(trimmed) ?? trimmed;
            setDraft(targetUrl);
            setView({ kind: "uncaptured", input: trimmed, url: targetUrl, reply, networkDetail: null });
          }
        } else {
          setView({ kind: "results", input: trimmed, reply });
        }
      },
      (error: unknown) => {
        if (controller.signal.aborted || requestIdRef.current !== id) return;
        controllerRef.current = null;
        setLoading(false);
        const message = error instanceof Error ? error.message : String(error);
        const candidateUrl = isMissingHolderError(message) ? detectUrlCandidate(trimmed) : null;
        if (candidateUrl) {
          setView({
            kind: "uncaptured",
            input: trimmed,
            url: candidateUrl,
            reply: null,
            networkDetail: message,
          });
        } else {
          setView({ kind: "error", input: trimmed, message });
        }
      },
    );
  }

  function submit(raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) return;
    setHistory((previous) => pushHistory(previous, trimmed, "content"));
    setDraft(trimmed);
    setTab("content");
    if (!isBrowseRoute) {
      void navigate({ to: "/browse" });
    }
    runLookup(trimmed);
  }

  function openUrl(url: string) {
    submit(url);
  }

  function goHome() {
    abortActive();
    requestIdRef.current += 1;
    setLoading(false);
    setHistory(EMPTY_HISTORY);
    setDraft("");
    setTab("content");
    setView({ kind: "landing" });
    if (!isBrowseRoute) {
      void navigate({ to: "/browse" });
    }
  }

  function selectTab(nextTab: PageTab) {
    setTab(nextTab);
    setHistory((previous) => setHistoryTab(previous, nextTab));
  }

  function goBack() {
    if (!canBack(history)) return;
    const next = stepBack(history);
    const entry = currentEntry(next);
    setHistory(next);
    if (!isBrowseRoute) {
      void navigate({ to: "/browse" });
    }
    if (entry) {
      setDraft(entry.input);
      setTab(entry.tab);
      runLookup(entry.input);
    }
  }

  function goForward() {
    if (!canForward(history)) return;
    const next = stepForward(history);
    const entry = currentEntry(next);
    setHistory(next);
    if (!isBrowseRoute) {
      void navigate({ to: "/browse" });
    }
    if (entry) {
      setDraft(entry.input);
      setTab(entry.tab);
      runLookup(entry.input);
    }
  }

  function reload() {
    const entry = currentEntry(history);
    if (!entry) return;
    if (!isBrowseRoute) {
      void navigate({ to: "/browse" });
    }
    runLookup(entry.input);
  }

  function cancel() {
    abortActive();
    requestIdRef.current += 1;
    setLoading(false);
    setView({ kind: "error", input: draft, message: "Query cancelled." });
  }

  function activeInput(): HTMLInputElement | null {
    return (isHome ? homeInputRef.current : omniboxInputRef.current) ?? homeInputRef.current ?? omniboxInputRef.current;
  }

  function focusOmnibox() {
    const target = activeInput();
    target?.focus();
    target?.select();
  }

  function fillStarter(chip: string) {
    setDraft(chip);
    activeInput()?.focus();
  }

  useMenuEvents((id) => {
    if (id === "refresh" && isBrowseRoute && current !== null) {
      reload();
    }
  });

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "l") {
      event.preventDefault();
      focusOmnibox();
      return;
    }
    if (!isBrowseRoute) return;
    if (event.metaKey && event.key === "[") {
      event.preventDefault();
      goBack();
      return;
    }
    if (event.metaKey && event.key === "]") {
      event.preventDefault();
      goForward();
      return;
    }
    if (event.altKey && event.key === "ArrowLeft" && !isEditableTarget(event.target)) {
      event.preventDefault();
      goBack();
      return;
    }
    if (event.altKey && event.key === "ArrowRight" && !isEditableTarget(event.target)) {
      event.preventDefault();
      goForward();
      return;
    }
    if (event.key === "Escape" && loading) {
      event.preventDefault();
      cancel();
    }
  });

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const value: BrowseContextValue = {
    scope,
    history,
    current,
    draft,
    setDraft,
    tab,
    selectTab,
    loading,
    view,
    isBrowseRoute,
    isHome,
    canBack: canBack(history),
    canForward: canForward(history),
    canReload: current !== null,
    submit,
    openUrl,
    goHome,
    goBack,
    goForward,
    reload,
    cancel,
    focusOmnibox,
    fillStarter,
    omniboxInputRef,
    homeInputRef,
  };

  return <BrowseContext.Provider value={value}>{children}</BrowseContext.Provider>;
}

export function useOptionalBrowse(): BrowseContextValue | null {
  return useContext(BrowseContext);
}

export function useBrowse(): BrowseContextValue {
  const context = useContext(BrowseContext);
  if (!context) {
    throw new Error("useBrowse must be used inside BrowseProvider");
  }
  return context;
}
