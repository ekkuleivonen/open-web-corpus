import { useRouterState } from "@tanstack/react-router";
import { Compass, Loader2 } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { control, type OmniboxHit, type OmniboxReply, type Scope } from "@/lib/control";
import { useMenuEvents } from "@/lib/native";
import {
  EMPTY_HISTORY,
  type HistoryState,
  canBack,
  canForward,
  currentEntry,
  detectUrlCandidate,
  formatCoverage,
  goBack,
  goForward,
  isMissingHolderError,
  pushHistory,
} from "./history";
import { Omnibox } from "./omnibox";
import { PageView, type PageTab } from "./page-view";
import { ResultsList } from "./results-list";
import { UncapturedView } from "./uncaptured-view";

type BrowseView =
  | { kind: "landing" }
  | { kind: "loading"; input: string }
  | { kind: "error"; input: string; message: string }
  | { kind: "results"; input: string; reply: OmniboxReply }
  | { kind: "uncaptured"; input: string; url: string; reply: OmniboxReply | null; networkDetail: string | null }
  | { kind: "page"; input: string; reply: OmniboxReply; hit: OmniboxHit };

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
  const [view, setView] = useState<BrowseView>({ kind: "landing" });
  const inputRef = useRef<HTMLInputElement>(null);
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

  function runLookup(input: string) {
    const trimmed = input.trim();
    abortActive();
    const id = ++requestIdRef.current;
    if (!trimmed) {
      setView({ kind: "landing" });
      return;
    }

    const controller = new AbortController();
    controllerRef.current = controller;
    setView({ kind: "loading", input: trimmed });

    control.query(trimmed, controller.signal, scope).then(
      (reply) => {
        if (controller.signal.aborted || requestIdRef.current !== id) return;
        controllerRef.current = null;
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
    setHistory((previous) => pushHistory(previous, trimmed));
    setDraft(trimmed);
    setTab("content");
    runLookup(trimmed);
  }

  function handleBack() {
    if (!canBack(history)) return;
    const next = goBack(history);
    const entry = currentEntry(next);
    setHistory(next);
    if (entry) {
      setDraft(entry.input);
      setTab("content");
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
      setTab("content");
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
    setView({ kind: "error", input: draft, message: "Query cancelled." });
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
    if (event.key === "Escape" && view.kind === "loading") {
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
        onCancel={handleCancel}
        canBack={canBack(history)}
        canForward={canForward(history)}
        loading={view.kind === "loading"}
        isUrl={view.kind === "page" || view.kind === "uncaptured"}
        inputRef={inputRef}
      />

      {view.kind === "landing" ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
          <Compass className="size-8 text-muted-foreground/70" aria-hidden="true" />
          <h1 className="text-base font-semibold text-foreground">Browse the corpus</h1>
          <p className="max-w-md text-xs leading-relaxed text-muted-foreground">
            Enter a web address to open a page, or type words and filters such as{" "}
            <span className="font-mono text-foreground">site:example.org</span> to search indexed pages.
          </p>
        </div>
      ) : view.kind === "loading" ? (
        <div role="status" className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
          <Loader2 className="size-5 animate-spin text-muted-foreground" aria-hidden="true" />
          <p className="text-xs text-muted-foreground">
            Looking up <span className="font-mono text-foreground">{view.input}</span>…
          </p>
          <Button type="button" size="xs" variant="outline" onClick={handleCancel}>
            Cancel
          </Button>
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
        <ResultsList reply={view.reply} onOpenUrl={submit} />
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
          onTabChange={setTab}
          onOpenUrl={submit}
          onRefresh={handleRefresh}
        />
      )}
    </div>
  );
}
