import { ArrowLeft, ArrowRight, Compass, Globe, Search, SquareTerminal, UserPlus, X } from "lucide-react";
import { type RefObject, useEffect, useRef } from "react";
import { setupIntent } from "@/app/session";
import { TabsProvider, useOptionalTabs, useTabs } from "@/app/tabs";
import {
  type BrowseTab,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  committedBrowseInput,
  isBlankBrowseTab,
  tabElementId,
} from "@/app/tabs-state";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingProgress, LoadingTiles } from "@/components/loading-progress";
import {
  CorpusTelemetry,
  HOSTS_OVERVIEW_SQL,
  StartPageMark,
  buildBrowseCorpusChips,
  useStartPageCorpus,
} from "@/components/start-page-corpus";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { useChangeConnection } from "@/features/network/queries";
import { control, type Scope } from "@/lib/control";
import { isMac, shortcut } from "@/lib/native";
import { detectUrlCandidate, formatCoverage } from "./history";
import { OmniboxInput } from "./omnibox";
import { PageView } from "./page-view";
import { ResultsList } from "./results-list";
import { UncapturedView } from "./uncaptured-view";

const STARTER_CHIPS = [
  "books.toscrape.com",
  "site:example.org",
  "pattern:example.org/docs/*",
] as const;

export function BrowseScreen({
  scope,
  tab,
  active,
}: {
  scope?: Scope;
  tab?: BrowseTab;
  active?: boolean;
} = {}) {
  const existing = useOptionalTabs();
  if (existing) {
    if (tab) {
      return <BrowseTabContent tab={tab} active={active ?? existing.activeId === tab.id} />;
    }
    if (existing.active.kind === "browse") {
      return <BrowseTabContent tab={existing.active} active={active ?? true} />;
    }
    return null;
  }
  if (!scope) {
    throw new Error("BrowseScreen requires TabsProvider or a scope prop");
  }
  return (
    <TabsProvider scope={scope}>
      <ActiveBrowseScreen />
    </TabsProvider>
  );
}

function keyboardFocusIsOnTab(tabId: string): boolean {
  const focused = document.activeElement;
  return focused?.id === tabElementId(tabId) && focused.matches(":focus-visible");
}

function ActiveBrowseScreen() {
  const { active } = useTabs();
  if (active.kind !== "browse") return null;
  return <BrowseTabContent tab={active} active={true} />;
}

function BrowseToolbar({ tab, inputRef }: { tab: BrowseTab; inputRef: RefObject<HTMLInputElement | null> }) {
  const {
    setBrowseDraft,
    submitBrowse,
    goBrowseBack,
    goBrowseForward,
    reloadBrowse,
    cancelBrowse,
  } = useTabs();

  const canBack = canBrowseBack(tab);
  const canForward = canBrowseForward(tab);
  const canReload = canBrowseReload(tab);
  const committedInput = committedBrowseInput(tab);
  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";

  function handleOmniboxRevert() {
    if (!tab.loading && committedInput !== null && tab.draft !== committedInput) {
      setBrowseDraft(tab.id, committedInput);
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
          onClick={() => goBrowseBack(tab.id)}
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
          onClick={() => goBrowseForward(tab.id)}
        >
          <ArrowRight />
        </Button>
      </div>
      <OmniboxInput
        value={tab.draft}
        onChange={(value) => setBrowseDraft(tab.id, value)}
        onSubmit={(value) => submitBrowse(tab.id, value)}
        onCancel={() => cancelBrowse(tab.id)}
        onEscape={handleOmniboxRevert}
        onBlur={handleOmniboxRevert}
        onReload={canReload ? () => reloadBrowse(tab.id) : undefined}
        canReload={canReload}
        loading={tab.loading}
        placeholder="Enter a URL or search saved pages…"
        inputRef={inputRef}
        className="flex-1"
      />
    </div>
  );
}

function BrowseTabContent({ tab, active }: { tab: BrowseTab; active: boolean }) {
  const {
    scope,
    openSqlTab,
    openAgentTab,
    openUtilityTab,
    convertBlankTabToSql,
    convertBlankTabToAgent,
    setBrowseDraft,
    submitBrowse,
    openBrowseUrl,
    fetchBrowseUrl,
    selectBrowsePageTab,
    reloadBrowse,
    cancelBrowse,
    fillBrowseStarter,
    registerBrowseInput,
  } = useTabs();

  const blank = isBlankBrowseTab(tab);
  const looksLikeUrl = detectUrlCandidate(tab.draft) !== null;
  const startInputRef = useRef<HTMLInputElement | null>(null);
  const toolbarInputRef = useRef<HTMLInputElement | null>(null);
  const corpus = useStartPageCorpus(scope, active && blank);
  const liveChips = buildBrowseCorpusChips(corpus);
  const changeConnection = useChangeConnection();
  const isSolo = corpus.boardPeers !== null && corpus.boardPeers <= 1;

  useEffect(() => {
    const input = blank ? startInputRef.current : toolbarInputRef.current;
    registerBrowseInput(tab.id, input);
    return () => registerBrowseInput(tab.id, null);
  }, [tab.id, blank, active, registerBrowseInput]);

  useEffect(() => {
    if (active && blank && !keyboardFocusIsOnTab(tab.id)) {
      startInputRef.current?.focus();
    }
  }, [active, blank, tab.id]);

  return (
    <div hidden={!active} className="flex min-h-0 flex-1 flex-col">
      {!blank && <BrowseToolbar tab={tab} inputRef={toolbarInputRef} />}
      <div
        aria-busy={tab.loading}
        className={`flex min-h-0 flex-1 flex-col overflow-hidden transition-opacity ${
          tab.loading && tab.view.kind !== "landing" && tab.view.kind !== "fetching"
            ? "pointer-events-none opacity-60"
            : ""
        }`}
      >
        {tab.view.kind === "landing" ? (
          blank ? (
            active ? (
              <div className="flex flex-1 flex-col items-center justify-start overflow-y-auto px-6 pt-[19.5vh] pb-16">
                <div className="flex w-full max-w-2xl flex-col items-center text-center">
                  <StartPageMark />
                  <CorpusTelemetry
                    corpus={corpus}
                    onOpenNetwork={() => openUtilityTab("network")}
                    onOpenCorpusSql={() => openSqlTab(HOSTS_OVERVIEW_SQL)}
                  />
                  <div
                    role="group"
                    aria-label="New tab mode"
                    className="mb-6 inline-flex rounded-xl border border-border bg-card p-1"
                  >
                    <Button
                      type="button"
                      size="xs"
                      variant="segment"
                      aria-pressed={true}
                      onClick={() => startInputRef.current?.focus()}
                      className="h-7 min-w-24 px-3.5"
                    >
                      <Compass className="size-3.5" />
                      Browse
                    </Button>
                    <Button
                      type="button"
                      size="xs"
                      variant="segment"
                      aria-pressed={false}
                      onClick={() => {
                        if (tab.draft.trim().length > 0) {
                          openSqlTab();
                        } else {
                          convertBlankTabToSql(tab.id);
                        }
                      }}
                      className="h-7 min-w-24 px-3.5"
                    >
                      <SquareTerminal className="size-3.5" />
                      SQL
                    </Button>
                    <Button
                      type="button"
                      size="xs"
                      variant="segment"
                      aria-pressed={false}
                      onClick={() => {
                        if (tab.draft.trim().length > 0) {
                          openAgentTab({ draft: tab.draft.trim() });
                        } else {
                          convertBlankTabToAgent(tab.id);
                        }
                      }}
                      className="h-7 min-w-24 px-3.5"
                    >
                      <AgentIcon className="size-3.5" />
                      Agent
                    </Button>
                  </div>

                  <form
                    role="search"
                    className="mb-7 flex h-13 w-full max-w-2xl items-center gap-3 rounded-full border border-border bg-card pl-5 pr-2.5 transition-colors focus-within:border-input"
                    onSubmit={(event) => {
                      event.preventDefault();
                      submitBrowse(tab.id, tab.draft);
                    }}
                  >
                    <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
                      {tab.loading ? (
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
                      value={tab.draft}
                      onChange={(event) => setBrowseDraft(tab.id, event.target.value)}
                      className="h-full min-w-0 flex-1 bg-transparent py-0 text-[15px] leading-none text-foreground outline-none placeholder:text-muted-foreground"
                    />
                    {tab.draft.length > 0 && !tab.loading && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-xs"
                        aria-label="Clear"
                        title="Clear"
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => {
                          setBrowseDraft(tab.id, "");
                          startInputRef.current?.focus();
                        }}
                        className="rounded-full"
                      >
                        <X />
                      </Button>
                    )}
                    {tab.loading ? (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => cancelBrowse(tab.id)}
                        className="h-8 rounded-full px-4 text-xs font-medium"
                      >
                        Cancel
                      </Button>
                    ) : (
                      <Button
                        type="submit"
                        size="sm"
                        disabled={!tab.draft.trim()}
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
                              onClick={() => submitBrowse(tab.id, chip.query)}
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
                              onClick={() => fillBrowseStarter(tab.id, chip)}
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
                    {isSolo && (
                      <div className="mt-1 flex flex-wrap items-center justify-center gap-2 rounded-full border border-border/70 bg-panel/70 px-3.5 py-1.5 text-xs text-muted-foreground">
                        <UserPlus className="size-3.5 text-info-foreground" />
                        <span>Running on this computer only.</span>
                        <button
                          type="button"
                          onClick={() => openUtilityTab("network")}
                          className="font-medium text-info-foreground hover:underline"
                        >
                          Add a peer for backups & faster crawls
                        </button>
                        <span aria-hidden className="text-border">·</span>
                        <button
                          type="button"
                          onClick={() => {
                            setupIntent.set("join");
                            changeConnection.mutate(() => control.selectConnection(null));
                          }}
                          className="hover:text-foreground hover:underline"
                        >
                          Have an invitation?
                        </button>
                      </div>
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
        ) : tab.view.kind === "fetching" ? (
          <LoadingProgress
            startedAt={tab.view.startedAt}
            label={tab.view.phase === "requesting" ? "Requesting capture…" : "Capturing page…"}
            detail={tab.view.url}
            onCancel={() => cancelBrowse(tab.id)}
            handleEscape={false}
          />
        ) : tab.view.kind === "error" ? (
          <div role="alert" className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
            <p className="text-sm font-medium text-destructive-foreground">
              {tab.view.title ?? "Could not complete lookup"}
            </p>
            {tab.view.url && (
              <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
                {tab.view.url}
              </p>
            )}
            <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
              {tab.view.message}
            </p>
            <Button type="button" size="sm" variant="outline" onClick={() => reloadBrowse(tab.id)}>
              Try again
            </Button>
          </div>
        ) : tab.view.kind === "results" ? (
          <ResultsList
            reply={tab.view.reply}
            query={tab.view.input}
            onOpenUrl={(url) => openBrowseUrl(tab.id, url)}
          />
        ) : tab.view.kind === "uncaptured" ? (
          (() => {
            const uncaptured = tab.view;
            return (
              <UncapturedView
                scope={scope}
                url={uncaptured.url}
                reply={uncaptured.reply}
                networkDetail={uncaptured.networkDetail}
                fetchRequested={uncaptured.fetchRequested}
                onFetch={() => fetchBrowseUrl(tab.id, uncaptured.url)}
                onRefresh={() => reloadBrowse(tab.id)}
              />
            );
          })()
        ) : (
          <PageView
            scope={scope}
            hit={tab.view.hit}
            coverage={formatCoverage(tab.view.reply)}
            tab={tab.tab}
            onTabChange={(next) => selectBrowsePageTab(tab.id, next)}
            onOpenUrl={(url) => openBrowseUrl(tab.id, url)}
            onRefresh={() => reloadBrowse(tab.id)}
          />
        )}
      </div>
    </div>
  );
}
