import { ArrowLeft, ArrowRight, Compass, Globe, Loader2, Search, Sparkles, SquareTerminal, X } from "lucide-react";
import { type RefObject, useEffect, useRef } from "react";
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
import { OwcLogo } from "@/components/brand/owc-logo";
import { LoadingProgress } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import type { Scope } from "@/lib/control";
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
              <div className="flex flex-1 flex-col items-center justify-start overflow-y-auto px-6 pt-[24vh] pb-16">
                <div className="flex w-full max-w-2xl flex-col items-center text-center">
                  <OwcLogo className="mb-6 h-7 w-auto text-foreground" />
                  <div
                    role="group"
                    aria-label="New tab mode"
                    className="mb-3 inline-flex rounded-lg border bg-accent p-0.5"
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
                      <Sparkles className="size-3.5" />
                      Agent
                    </Button>
                  </div>

                  <form
                    role="search"
                    className="mb-5 flex h-12 w-full max-w-2xl items-center gap-2.5 rounded-full border border-input bg-background pl-5 pr-2.5 transition-colors focus-within:border-ring/50 focus-within:ring-2 focus-within:ring-ring/25"
                    onSubmit={(event) => {
                      event.preventDefault();
                      submitBrowse(tab.id, tab.draft);
                    }}
                  >
                    <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
                      {tab.loading ? (
                        <Loader2 className="size-4.5 animate-spin" />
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
                        {looksLikeUrl ? "Go" : "Search"}
                      </Button>
                    )}
                  </form>

                  <div className="flex flex-col items-center gap-2.5">
                    <div className="flex flex-wrap items-center justify-center gap-1.5">
                      <span className="mr-0.5 text-[11px] text-muted-foreground">Try</span>
                      {STARTER_CHIPS.map((chip) => (
                        <button
                          key={chip}
                          type="button"
                          onClick={() => fillBrowseStarter(tab.id, chip)}
                          className="rounded-[var(--control-radius)] border bg-panel px-2.5 py-1 font-mono text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                        >
                          {chip}
                        </button>
                      ))}
                    </div>
                    <p className="text-[11px] text-muted-foreground">
                      Press <Kbd>{shortcut("L")}</Kbd> to search saved pages
                    </p>
                  </div>
                </div>
              </div>
            ) : null
          ) : (
            <div className="flex flex-1 items-center justify-center p-8 text-xs text-muted-foreground">
              <Loader2 className="size-4 animate-spin" aria-hidden="true" />
            </div>
          )
        ) : tab.view.kind === "fetching" ? (
          <LoadingProgress
            startedAt={tab.view.startedAt}
            label={tab.view.phase === "requesting" ? "Requesting fetch…" : "Fetching page…"}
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
