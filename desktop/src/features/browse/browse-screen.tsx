import { ArrowLeft, ArrowRight, Globe, Search, X } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import { ResearchProvider, useOptionalResearch, useResearch } from "@/app/research";
import {
  type BrowseState,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  committedBrowseInput,
  isBlankBrowse,
  researchElementId,
} from "@/app/research-state";
import { openDialog } from "@/features/computers/list";
import { joiningIn } from "@/app/session";
import { LoadingProgress, LoadingTiles } from "@/components/loading-progress";
import {
  CorpusTelemetry,
  HOSTS_OVERVIEW_SQL,
  buildBrowseCorpusChips,
  useStartPageCorpus,
} from "@/components/start-page-corpus";
import { StartPageMark } from "@/components/start-page-mark";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { buildSelectionsContextChip, buildViewContextChip } from "@/features/agent/state";
import { type Scope } from "@/lib/control";
import { isMac, shortcut } from "@/lib/native";
import { detectUrlCandidate, formatCoverage } from "./history";
import { OmniboxInput } from "./omnibox";
import type { RecordRequest } from "./add-to-view";
import { PageView, type RecordPage } from "./page-view";
import { type Anchor, recordPhase, recordPrompt } from "./record";
import { RecordPanel } from "./record-panel";
import { ResultsList } from "./results-list";
import { UncapturedView } from "./uncaptured-view";

const STARTER_CHIPS = [
  "books.toscrape.com",
  "site:example.org",
  "pattern:example.org/docs/*",
] as const;

export function BrowseScreen({
  scope,
  researchId,
  browse,
  active,
}: {
  scope?: Scope;
  researchId?: string;
  browse?: BrowseState;
  active?: boolean;
} = {}) {
  const existing = useOptionalResearch();
  if (existing) {
    if (researchId && browse) {
      return (
        <BrowseContent
          researchId={researchId}
          browse={browse}
          active={active ?? (existing.operationalView === null && existing.activeResearchId === researchId && existing.active.view === "browse")}
        />
      );
    }
    return (
      <BrowseContent
        researchId={existing.active.id}
        browse={existing.active.browse}
        active={active ?? (existing.operationalView === null && existing.active.view === "browse")}
      />
    );
  }
  if (!scope) {
    throw new Error("BrowseScreen requires ResearchProvider or a scope prop");
  }
  return (
    <ResearchProvider scope={scope}>
      <ActiveBrowseScreen />
    </ResearchProvider>
  );
}

function keyboardFocusIsOnChrome(researchId: string): boolean {
  const focused = document.activeElement;
  if (!focused) return false;
  if (focused.id === researchElementId(researchId) && focused.matches(":focus-visible")) return true;
  return Boolean(focused.closest('header [role="tablist"], aside[aria-label="Researches and navigation"]'));
}

function ActiveBrowseScreen() {
  const { active } = useResearch();
  return <BrowseContent researchId={active.id} browse={active.browse} active={true} />;
}

function BrowseToolbar({
  researchId,
  browse,
  inputRef,
}: {
  researchId: string;
  browse: BrowseState;
  inputRef: RefObject<HTMLInputElement | null>;
}) {
  const {
    setBrowseDraft,
    submitBrowse,
    goBrowseBack,
    goBrowseForward,
    reloadBrowse,
    cancelBrowse,
  } = useResearch();

  const canBack = canBrowseBack(browse);
  const canForward = canBrowseForward(browse);
  const canReload = canBrowseReload(browse);
  const committedInput = committedBrowseInput(browse);
  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";

  function handleOmniboxRevert() {
    if (!browse.loading && committedInput !== null && browse.draft !== committedInput) {
      setBrowseDraft(researchId, committedInput);
    }
  }

  return (
    <div
      role="toolbar"
      aria-label="Browse toolbar"
      className="flex h-10 shrink-0 items-center gap-2 border-b bg-background px-3"
    >
      <div className="flex shrink-0 items-center gap-1">
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Back"
          title={backTitle}
          disabled={!canBack}
          onClick={() => goBrowseBack(researchId)}
        >
          <ArrowLeft />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Forward"
          title={forwardTitle}
          disabled={!canForward}
          onClick={() => goBrowseForward(researchId)}
        >
          <ArrowRight />
        </Button>
      </div>
      <OmniboxInput
        value={browse.draft}
        onChange={(value) => setBrowseDraft(researchId, value)}
        onSubmit={(value) => submitBrowse(researchId, value)}
        onCancel={() => cancelBrowse(researchId)}
        onEscape={handleOmniboxRevert}
        onBlur={handleOmniboxRevert}
        onReload={canReload ? () => reloadBrowse(researchId) : undefined}
        canReload={canReload}
        loading={browse.loading}
        placeholder="Enter a URL or search saved pages…"
        inputRef={inputRef}
        className="flex-1"
      />
    </div>
  );
}

function BrowseContent({
  researchId,
  browse,
  active,
}: {
  researchId: string;
  browse: BrowseState;
  active: boolean;
}) {
  const {
    scope,
    researches,
    startViewAuthor,
    openBrowse,
    openSql,
    openOperational,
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
    registerBrowseInput,
  } = useResearch();

  const [record, setRecord] = useState<{ id: string; target: string | null; anchor: Anchor | null } | null>(null);
  const recordResearch = researches.find((item) => item.id === record?.id);
  const recordOpen = recordResearch !== undefined && recordPhase(recordResearch.agent).kind !== "saved";
  const pageUrl = browse.view.kind === "page" ? browse.view.hit.url : null;

  useEffect(() => {
    const dock = () => setRecord((current) => (current?.anchor ? { ...current, anchor: null } : current));
    const scrolled = (event: Event) => {
      if (!(event.target as Element).closest?.("[data-add-to-view]")) dock();
    };
    window.addEventListener("scroll", scrolled, true);
    return () => {
      window.removeEventListener("scroll", scrolled, true);
      dock();
    };
  }, [pageUrl, browse.tab]);

  function findRecord(page: RecordPage, { selections, comment, view, anchor }: RecordRequest) {
    const contexts = [buildSelectionsContextChip({ ...page, selections })];
    const id = startViewAuthor({
      contexts: view ? [...contexts, buildViewContextChip(view)] : contexts,
      prompt: recordPrompt(view?.name ?? null, comment),
    });
    setRecord({ id, target: view?.name ?? null, anchor });
  }

  const blank = isBlankBrowse(browse);
  const canForwardFromStart = blank && canBrowseForward(browse);
  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";
  const looksLikeUrl = detectUrlCandidate(browse.draft) !== null;
  const startInputRef = useRef<HTMLInputElement | null>(null);
  const toolbarInputRef = useRef<HTMLInputElement | null>(null);
  const corpus = useStartPageCorpus(scope, active && blank);
  const liveChips = buildBrowseCorpusChips(corpus);
  const isSinglePeerNetwork = !corpus.solo && corpus.boardPeers !== null && corpus.boardPeers <= 1;

  useEffect(() => {
    const input = blank ? startInputRef.current : toolbarInputRef.current;
    registerBrowseInput(researchId, input);
    return () => registerBrowseInput(researchId, null);
  }, [researchId, blank, active, registerBrowseInput]);

  useEffect(() => {
    if (active && blank && !keyboardFocusIsOnChrome(researchId)) {
      startInputRef.current?.focus();
    }
  }, [active, blank, researchId]);

  const handleOpenUrl = (url: string, newResearch = false) => {
    if (newResearch) {
      openBrowse(url, { newResearch: true, autoFetch: true });
      return;
    }
    openBrowseUrl(researchId, url);
  };

  return (
    <div id={`research-panel-${researchId}-browse`} role="tabpanel" hidden={!active} className="flex min-h-0 flex-1 flex-col">
      {!blank ? (
        <BrowseToolbar researchId={researchId} browse={browse} inputRef={toolbarInputRef} />
      ) : canForwardFromStart ? (
        <div
          role="toolbar"
          aria-label="Browse history"
          className="flex h-10 shrink-0 items-center gap-1 border-b bg-background px-3"
        >
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Back"
            title={backTitle}
            disabled
            onClick={() => goBrowseBack(researchId)}
          >
            <ArrowLeft />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Forward"
            title={forwardTitle}
            onClick={() => goBrowseForward(researchId)}
          >
            <ArrowRight />
          </Button>
        </div>
      ) : null}
      <div
        aria-busy={browse.loading}
        className={`flex min-h-0 flex-1 flex-col overflow-hidden transition-opacity ${
          browse.loading && browse.view.kind !== "landing" && browse.view.kind !== "fetching"
            ? "pointer-events-none opacity-60"
            : ""
        }`}
      >
        {browse.view.kind === "landing" ? (
          blank ? (
            active ? (
              <div className="flex flex-1 flex-col items-center justify-start overflow-y-auto px-6 pt-[19.5vh] pb-16">
                <div className="flex w-full max-w-2xl flex-col items-center text-center">
                  <StartPageMark />
                  <CorpusTelemetry
                    corpus={corpus}
                    onOpenNetwork={() => openOperational("network")}
                    onOpenCorpusSql={() => openSql(HOSTS_OVERVIEW_SQL)}
                  />

                  <form
                    role="search"
                    className="mb-7 flex h-13 w-full max-w-2xl items-center gap-3 rounded-full border border-border bg-card pl-5 pr-2.5 transition-colors focus-within:border-input"
                    onSubmit={(event) => {
                      event.preventDefault();
                      submitBrowse(researchId, browse.draft);
                    }}
                  >
                    <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
                      {browse.loading ? (
                        <LoadingTiles />
                      ) : looksLikeUrl ? (
                        <Globe className="size-4.5" />
                      ) : (
                        <Search className="size-4.5" />
                      )}
                    </span>
                    <input
                      ref={startInputRef}
                      type="text"
                      aria-label="Address or query"
                      placeholder="Enter a URL or search saved pages…"
                      autoComplete="off"
                      autoCapitalize="none"
                      spellCheck={false}
                      value={browse.draft}
                      onChange={(event) => setBrowseDraft(researchId, event.target.value)}
                      className="h-full min-w-0 flex-1 bg-transparent py-0 text-[15px] leading-none text-foreground outline-none placeholder:text-muted-foreground"
                    />
                    {browse.draft.length > 0 && !browse.loading && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-xs"
                        aria-label="Clear"
                        title="Clear"
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => {
                          setBrowseDraft(researchId, "");
                          startInputRef.current?.focus();
                        }}
                        className="rounded-full"
                      >
                        <X />
                      </Button>
                    )}
                    {browse.loading ? (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => cancelBrowse(researchId)}
                        className="h-8 rounded-full px-4 text-xs font-medium"
                      >
                        Cancel
                      </Button>
                    ) : (
                      <Button
                        type="submit"
                        size="sm"
                        disabled={!browse.draft.trim()}
                        className="h-8 rounded-full px-4 text-xs font-medium"
                      >
                        Go
                      </Button>
                    )}
                  </form>

                  <div className="flex flex-col items-center gap-3.5">
                    <div className="flex flex-wrap items-center justify-center gap-1.5">
                      {liveChips.length > 0 ? (
                        <>
                          <span className="type-label mr-1">In corpus</span>
                          {liveChips.map((chip) => (
                            <button
                              key={chip.key}
                              type="button"
                              title={chip.title}
                              onClick={() => submitBrowse(researchId, chip.query)}
                              className="inline-flex cursor-default items-center gap-1.5 rounded-full border border-border/60 bg-secondary/80 px-3 py-1 font-mono text-[11.5px] text-foreground/85 transition-colors hover:border-input hover:bg-accent hover:text-foreground"
                            >
                              <span className="max-w-72 truncate">{chip.label}</span>
                              {chip.meta && (
                                <span className="type-telemetry text-[10.5px] text-muted-foreground">{chip.meta}</span>
                              )}
                            </button>
                          ))}
                        </>
                      ) : (
                        <>
                          <span className="type-label mr-1">Try</span>
                          {STARTER_CHIPS.map((chip) => (
                            <button
                              key={chip}
                              type="button"
                              onClick={() => fillBrowseStarter(researchId, chip)}
                              className="rounded-full bg-secondary px-3.5 py-1.5 font-mono text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                            >
                              {chip}
                            </button>
                          ))}
                        </>
                      )}
                    </div>
                    <p className="text-xs text-muted-foreground/80">
                      Press <Kbd>{shortcut("L")}</Kbd> to search saved pages
                    </p>
                    {isSinglePeerNetwork && (
                      <p className="text-xs text-muted-foreground">
                        You’re running a single instance of OWC.{" "}
                        <button
                          type="button"
                          onClick={() => openDialog.set({ add: null })}
                          className="font-medium text-info-foreground hover:underline"
                        >
                          Add another computer
                        </button>{" "}
                        or{" "}
                        <button
                          type="button"
                          onClick={() => {
                            joiningIn.set(scope.generation);
                            openOperational("network");
                          }}
                          className="font-medium text-info-foreground hover:underline"
                        >
                          join a network
                        </button>
                      </p>
                    )}
                  </div>
                </div>
              </div>
            ) : null
          ) : (
            <div className="flex flex-1 items-center justify-center p-8 text-xs text-muted-foreground">
              <LoadingTiles />
            </div>
          )
        ) : browse.view.kind === "fetching" ? (
          <LoadingProgress
            startedAt={browse.view.startedAt}
            label={browse.view.phase === "requesting" ? "Requesting capture…" : "Capturing page…"}
            detail={browse.view.url}
            onCancel={() => cancelBrowse(researchId)}
            handleEscape={false}
          />
        ) : browse.view.kind === "error" ? (
          <div role="alert" className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
            <p className="text-sm font-medium text-destructive-foreground">
              {browse.view.title ?? "Could not complete lookup"}
            </p>
            {browse.view.url && (
              <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
                {browse.view.url}
              </p>
            )}
            <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
              {browse.view.message}
            </p>
            <Button type="button" size="sm" variant="outline" onClick={() => reloadBrowse(researchId)}>
              Try again
            </Button>
          </div>
        ) : browse.view.kind === "results" ? (
          <ResultsList
            reply={browse.view.reply}
            query={browse.view.input}
            solo={corpus.solo}
            onOpenUrl={handleOpenUrl}
          />
        ) : browse.view.kind === "uncaptured" ? (
          (() => {
            const uncaptured = browse.view;
            return (
              <UncapturedView
                scope={scope}
                url={uncaptured.url}
                reply={uncaptured.reply}
                networkDetail={uncaptured.networkDetail}
                fetchRequested={uncaptured.fetchRequested}
                onFetch={() => fetchBrowseUrl(researchId, uncaptured.url)}
                onRefresh={() => reloadBrowse(researchId)}
              />
            );
          })()
        ) : (
          <PageView
            scope={scope}
            hit={browse.view.hit}
            coverage={formatCoverage(browse.view.reply)}
            tab={browse.tab}
            onTabChange={(next) => selectBrowsePageTab(researchId, next)}
            onOpenUrl={handleOpenUrl}
            onRefresh={() => reloadBrowse(researchId)}
            onFindRecord={recordOpen ? undefined : findRecord}
          />
        )}
      </div>
      {recordResearch && (
        <RecordPanel
          key={recordResearch.id}
          scope={scope}
          research={recordResearch}
          target={record?.target ?? null}
          anchor={record?.anchor ?? null}
          onHide={() => setRecord(null)}
        />
      )}
    </div>
  );
}
