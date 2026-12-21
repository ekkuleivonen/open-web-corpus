import { Globe, Loader2, Search, X } from "lucide-react";
import { useEffect } from "react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import type { Scope } from "@/lib/control";
import { shortcut } from "@/lib/native";
import { BrowseProvider, useBrowse, useOptionalBrowse } from "./browse-context";
import { detectUrlCandidate, formatCoverage } from "./history";
import { PageView } from "./page-view";
import { ResultsList } from "./results-list";
import { UncapturedView } from "./uncaptured-view";

const STARTER_CHIPS = [
  "books.toscrape.com",
  "site:example.org",
  "pattern:example.org/docs/*",
] as const;

export function BrowseScreen({ scope }: { scope?: Scope } = {}) {
  const existing = useOptionalBrowse();
  if (existing) {
    return <BrowseContent />;
  }
  if (!scope) {
    throw new Error("BrowseScreen requires BrowseProvider or a scope prop");
  }
  return (
    <BrowseProvider scope={scope}>
      <BrowseContent />
    </BrowseProvider>
  );
}

function BrowseContent() {
  const {
    scope,
    draft,
    setDraft,
    tab,
    selectTab,
    loading,
    view,
    isBrowseRoute,
    isHome,
    submit,
    openUrl,
    reload,
    cancel,
    fillStarter,
    homeInputRef,
  } = useBrowse();

  const looksLikeUrl = detectUrlCandidate(draft) !== null;

  useEffect(() => {
    if (isHome) {
      homeInputRef.current?.focus();
    }
  }, [isHome, homeInputRef]);

  return (
    <div hidden={!isBrowseRoute} className="flex min-h-0 flex-1 flex-col">
      <div
        aria-busy={loading}
        className={`flex min-h-0 flex-1 flex-col overflow-hidden transition-opacity ${
          loading && view.kind !== "landing" ? "pointer-events-none opacity-60" : ""
        }`}
      >
        {view.kind === "landing" ? (
          isHome ? (
            <div className="flex flex-1 flex-col items-center justify-center px-6 pb-16">
              <div className="flex w-full max-w-2xl flex-col items-center gap-5 text-center">
                <div className="flex flex-col items-center gap-2">
                  <OwcLogo className="h-7 w-auto text-foreground" />
                  <p className="text-xs text-muted-foreground">Browse the captured public web</p>
                </div>

                <form
                  role="search"
                  className="flex h-12 w-full items-center gap-2.5 rounded-xl border border-input bg-background pl-4 pr-2 shadow-sm transition-colors focus-within:border-foreground/30 focus-within:ring-2 focus-within:ring-ring/20"
                  onSubmit={(event) => {
                    event.preventDefault();
                    submit(draft);
                  }}
                >
                  <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
                    {loading ? (
                      <Loader2 className="size-4.5 animate-spin" />
                    ) : looksLikeUrl ? (
                      <Globe className="size-4.5" />
                    ) : (
                      <Search className="size-4.5" />
                    )}
                  </span>
                  <input
                    ref={homeInputRef}
                    type="text"
                    aria-label="Address or query"
                    placeholder="Enter a URL or search saved pages…"
                    autoComplete="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    value={draft}
                    onChange={(event) => setDraft(event.target.value)}
                    className="h-full min-w-0 flex-1 bg-transparent py-0 text-[15px] leading-none text-foreground outline-none placeholder:text-muted-foreground"
                  />
                  {draft.length > 0 && !loading && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label="Clear"
                      title="Clear"
                      onClick={() => {
                        setDraft("");
                        homeInputRef.current?.focus();
                      }}
                    >
                      <X />
                    </Button>
                  )}
                  {loading ? (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={cancel}
                      className="h-8 rounded-lg px-3.5 text-xs font-medium"
                    >
                      Cancel
                    </Button>
                  ) : (
                    <Button
                      type="submit"
                      size="sm"
                      disabled={!draft.trim()}
                      className="h-8 rounded-lg px-3.5 text-xs font-medium"
                    >
                      {looksLikeUrl ? "Go" : "Search"}
                    </Button>
                  )}
                </form>

                <div className="flex flex-col items-center gap-2.5">
                  <div className="flex flex-wrap items-center justify-center gap-1.5">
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
                    Press <Kbd>{shortcut("L")}</Kbd> anywhere to focus the address bar
                  </p>
                </div>
              </div>
            </div>
          ) : (
            <div className="flex flex-1 items-center justify-center p-8 text-xs text-muted-foreground">
              <Loader2 className="size-4 animate-spin" aria-hidden="true" />
            </div>
          )
        ) : view.kind === "error" ? (
          <div role="alert" className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
            <p className="text-sm font-medium text-destructive-foreground">Could not complete lookup</p>
            <p className="max-w-lg font-mono text-xs text-muted-foreground wrap-anywhere select-text">
              {view.message}
            </p>
            <Button type="button" size="sm" variant="outline" onClick={reload}>
              Try again
            </Button>
          </div>
        ) : view.kind === "results" ? (
          <ResultsList reply={view.reply} query={view.input} onOpenUrl={openUrl} />
        ) : view.kind === "uncaptured" ? (
          <UncapturedView
            scope={scope}
            url={view.url}
            reply={view.reply}
            networkDetail={view.networkDetail}
            onRefresh={reload}
          />
        ) : (
          <PageView
            scope={scope}
            hit={view.hit}
            coverage={formatCoverage(view.reply)}
            tab={tab}
            onTabChange={selectTab}
            onOpenUrl={openUrl}
            onRefresh={reload}
          />
        )}
      </div>
    </div>
  );
}
