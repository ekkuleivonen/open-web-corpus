import { useRouterState } from "@tanstack/react-router";
import { Compass } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { control, type OmniboxHit, type OmniboxReply, type Scope } from "@/lib/control";
import { shortcut, useMenuEvents } from "@/lib/native";
import {
  EMPTY_HISTORY,
  type HistoryState,
  type PageTab,
  canBack,
  canForward,
  currentEntry,
  detectUrlCandidate,
  formatCoverage,
  goBack,
  goForward,
  isMissingHolderError,
  pushHistory,
  setHistoryTab,
} from "./history";
import { Omnibox } from "./omnibox";
import { PageView } from "./page-view";
import { ResultsList } from "./results-list";
import { UncapturedView } from "./uncaptured-view";

type BrowseView =
  | { kind: "landing" }
  | { kind: "error"; input: string; message: string }
  | { kind: "results"; input: string; reply: OmniboxReply }
  | { kind: "uncaptured"; input: string; url: string; reply: OmniboxReply | null; networkDetail: string | null }
  | { kind: "page"; input: string; reply: OmniboxReply; hit: OmniboxHit };

const STARTER_CHIPS = [
  "site:example.org",
  "pattern:example.org/docs/*",
  "books.toscrape.com",
] as const;

function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const element = target as { tagName?: string; isContentEditable?: boolean };
  const tag = element.tagName?.toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || Boolean(element.isContentEditable);
}

export function BrowseScreen({ scope }: { scope: Scope }) {
  const visible = useRouterState({ select: (state) => state.location.pathname === "/browse" });
  const [history, setHistory] = useState<HistoryState>(EMPTY_HISTORY);
  const [draft, setDraft] = useState("");
  const [tab, setTab] = useState<PageTab>("content");
  const [loading, setLoading] = useState(false);
  const [view, setView] = useState<BrowseView>({ kind: "landing" });
  const inputRef = useRef<HTMLInputElement>(null);
  const autoFocusedRef = useRef(false);
  const controllerRef = useRef<AbortController | null>(null);
  const requestIdRef = useRef(0);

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

  useEffect(() => {
    if (visible && view.kind === "landing" && !autoFocusedRef.current) {
      autoFocusedRef.current = true;
      inputRef.current?.focus();
    }
  }, [visible, view.kind]);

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
    runLookup(trimmed);
  }

  function handleTabChange(nextTab: PageTab) {
    setTab(nextTab);
    setHistory((previous) => setHistoryTab(previous, nextTab));
  }

  function handleBack() {
    if (!canBack(history)) return;
    const next = goBack(history);
    const entry = currentEntry(next);
    setHistory(next);
    if (entry) {
      setDraft(entry.input);
      setTab(entry.tab);
      runLookup(entry.input);
    }
  }

  function handleForward() {
    if (!canForward(history)) return;
    const next = goForward(history);
    const entry = currentEntry(next);
    setHistory(next);
    if (entry) {
      setDraft(entry.input);
      setTab(entry.tab);
      runLookup(entry.input);
    }
  }

  function handleRefresh() {
    const entry = currentEntry(history);
    if (entry) runLookup(entry.input);
  }

  function handleCancel() {
    abortActive();
    requestIdRef.current += 1;
    setLoading(false);
    setView({ kind: "error", input: draft, message: "Query cancelled." });
  }

  function fillStarter(chip: string) {
    setDraft(chip);
    inputRef.current?.focus();
  }

  useMenuEvents((id) => {
    if (id === "refresh" && visible) handleRefresh();
  });

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if (!visible) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "l") {
      event.preventDefault();
      inputRef.current?.focus();
      inputRef.current?.select();
      return;
    }
    if (event.metaKey && event.key === "[") {
      event.preventDefault();
      handleBack();
      return;
    }
    if (event.metaKey && event.key === "]") {
      event.preventDefault();
      handleForward();
      return;
    }
    if (event.altKey && event.key === "ArrowLeft" && !isEditableTarget(event.target)) {
      event.preventDefault();
      handleBack();
      return;
    }
    if (event.altKey && event.key === "ArrowRight" && !isEditableTarget(event.target)) {
      event.preventDefault();
      handleForward();
      return;
    }
    if (event.key === "Escape" && loading) {
      event.preventDefault();
      handleCancel();
    }
  });

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <div hidden={!visible} className="flex min-h-0 flex-1 flex-col">
      <Omnibox
        value={draft}
        onChange={setDraft}
        onSubmit={submit}
        onBack={handleBack}
        onForward={handleForward}
        onRefresh={handleRefresh}
        onCancel={handleCancel}
        canBack={canBack(history)}
        canForward={canForward(history)}
        canRefresh={currentEntry(history) !== null}
        loading={loading}
        inputRef={inputRef}
      />

      <div
        aria-busy={loading}
        className={`flex min-h-0 flex-1 flex-col overflow-hidden transition-opacity ${
          loading ? "pointer-events-none opacity-60" : ""
        }`}
      >
        {view.kind === "landing" ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
            <Compass className="size-6 text-muted-foreground/60" aria-hidden="true" />
            <div className="space-y-1">
              <h1 className="text-sm font-semibold text-foreground">Browse the corpus</h1>
              <p className="max-w-sm text-xs text-muted-foreground">
                Enter a URL or search saved pages.
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-1.5 pt-1">
              {STARTER_CHIPS.map((chip) => (
                <button
                  key={chip}
                  type="button"
                  onClick={() => fillStarter(chip)}
                  className="rounded-[var(--control-radius)] border bg-panel px-2.5 py-1 font-mono text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                >
                  {chip}
                </button>
              ))}
            </div>
            <p className="text-[11px] text-muted-foreground">
              Press <Kbd>{shortcut("L")}</Kbd> to focus the address bar
            </p>
          </div>
        ) : view.kind === "error" ? (
          <div role="alert" className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
            <p className="text-sm font-medium text-destructive-foreground">Could not complete lookup</p>
            <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
              {view.message}
            </p>
            <Button type="button" size="sm" variant="outline" onClick={handleRefresh}>
              Try again
            </Button>
          </div>
        ) : view.kind === "results" ? (
          <ResultsList reply={view.reply} query={view.input} onOpenUrl={submit} />
        ) : view.kind === "uncaptured" ? (
          <UncapturedView
            scope={scope}
            url={view.url}
            reply={view.reply}
            networkDetail={view.networkDetail}
            onRefresh={handleRefresh}
          />
        ) : (
          <PageView
            scope={scope}
            hit={view.hit}
            coverage={formatCoverage(view.reply)}
            tab={tab}
            onTabChange={handleTabChange}
            onOpenUrl={submit}
            onRefresh={handleRefresh}
          />
        )}
      </div>
    </div>
  );
}
