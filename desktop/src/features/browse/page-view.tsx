import { AlertTriangle, Loader2 } from "lucide-react";
import { type ReactNode, useState } from "react";
import { StateDot, type Tone } from "@/components/state-dot";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { OmniboxHit, Scope } from "@/lib/control";
import { count } from "@/lib/text";
import { CaptureMenu } from "./capture-menu";
import { ContentView } from "./content-view";
import type { CoverageSummary } from "./history";
import { LinksView } from "./links-view";
import { RowsView } from "./rows-view";
import { type TimelineCapture, defaultCapture } from "./sql";
import { TimelineRail, useTimeline } from "./timeline";

export type PageTab = "content" | "links" | "rows";

const PAGE_TABS: readonly { id: PageTab; label: string }[] = [
  { id: "content", label: "Content" },
  { id: "links", label: "Links" },
  { id: "rows", label: "Rows" },
];

const HTTP_REASONS: Record<number, string> = {
  200: "OK",
  201: "Created",
  202: "Accepted",
  204: "No Content",
  206: "Partial Content",
  301: "Moved Permanently",
  302: "Found",
  303: "See Other",
  304: "Not Modified",
  307: "Temporary Redirect",
  308: "Permanent Redirect",
  400: "Bad Request",
  401: "Unauthorised",
  403: "Forbidden",
  404: "Not Found",
  410: "Gone",
  429: "Too Many Requests",
  500: "Internal Server Error",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
};

function formatStatus(capture: TimelineCapture): { tone: Tone; label: string } {
  if (capture.httpStatus === null) {
    return {
      tone: "warning",
      label: capture.flags.length > 0 ? `No response (${capture.flags.join(", ")})` : "No response",
    };
  }
  const reason = HTTP_REASONS[capture.httpStatus];
  const base = reason ? `${capture.httpStatus} ${reason}` : `HTTP ${capture.httpStatus}`;
  if (capture.change === "flagged") {
    const suffix = capture.redirectUrl
      ? "Redirect"
      : capture.flags.length > 0
        ? capture.flags.join(", ")
        : null;
    return { tone: "warning", label: suffix ? `${base} · ${suffix}` : base };
  }
  return { tone: capture.httpStatus >= 200 && capture.httpStatus < 300 ? "success" : "info", label: base };
}

export type PageTabProps = {
  scope: Scope;
  hit: OmniboxHit;
  capture: TimelineCapture;
  tab: PageTab;
  onOpenUrl: (url: string) => void;
};

export type PageViewProps = {
  scope: Scope;
  hit: OmniboxHit;
  coverage?: CoverageSummary;
  tab: PageTab;
  onTabChange: (tab: PageTab) => void;
  onOpenUrl: (url: string) => void;
  onRefresh: () => void;
  renderTimeline?: (props: {
    scope: Scope;
    hit: OmniboxHit;
    captures: TimelineCapture[];
    selectedCapture: TimelineCapture | null;
    onSelectCapture: (captureId: string) => void;
  }) => ReactNode;
  renderTab?: (props: PageTabProps) => ReactNode;
};

export function PageView({
  scope,
  hit,
  coverage,
  tab,
  onTabChange,
  onOpenUrl,
  onRefresh,
  renderTimeline,
  renderTab,
}: PageViewProps) {
  const [refreshTick, setRefreshTick] = useState(0);
  const targetKey = `${scope.generation}:${scope.networkId}:${hit.site}:${hit.url}`;
  const [selection, setSelection] = useState<{ key: string; captureId: string | null }>({
    key: targetKey,
    captureId: null,
  });

  const timeline = useTimeline(scope, hit.site, hit.url, refreshTick);
  const preferredCapture = defaultCapture(timeline.captures);
  const activeSelectionId = selection.key === targetKey ? selection.captureId : null;
  const selectedCapture =
    (activeSelectionId ? timeline.captures.find((item) => item.id === activeSelectionId) : null) ??
    preferredCapture;

  function handleSelectCapture(captureId: string) {
    setSelection({ key: targetKey, captureId });
  }

  function handleRefreshTimeline() {
    setRefreshTick((value) => value + 1);
  }

  function handleRefreshAll() {
    setRefreshTick((value) => value + 1);
    onRefresh();
  }

  const status = selectedCapture ? formatStatus(selectedCapture) : null;

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      {renderTimeline ? (
        renderTimeline({
          scope,
          hit,
          captures: timeline.captures,
          selectedCapture,
          onSelectCapture: handleSelectCapture,
        })
      ) : (
        <TimelineRail
          scope={scope}
          url={hit.url}
          captures={timeline.captures}
          selectedCaptureId={selectedCapture?.id ?? null}
          defaultCaptureId={preferredCapture?.id ?? null}
          hasMore={timeline.hasMore}
          isLoading={timeline.isLoading}
          isLoadingMore={timeline.isLoadingMore}
          error={timeline.error}
          coverage={timeline.coverage}
          indexingUncertain={timeline.indexingUncertain}
          onSelectCapture={handleSelectCapture}
          onLoadMore={timeline.loadMore}
          onRetry={timeline.retry}
          onRefresh={handleRefreshAll}
          onFetchComplete={handleRefreshTimeline}
        />
      )}

      <section className="flex min-w-0 flex-1 flex-col overflow-hidden">
        <div className="flex shrink-0 flex-col gap-2.5 border-b px-5 pt-4 pb-3">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0 space-y-1">
              <h1 className="text-base leading-snug font-semibold text-foreground wrap-anywhere select-text">
                {hit.title || hit.url}
              </h1>
              <p className="flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground">
                {selectedCapture && status ? (
                  <>
                    <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                      <StateDot tone={status.tone} />
                      <span>{status.label}</span>
                    </span>
                    <span aria-hidden="true">·</span>
                    <span className="uppercase">{selectedCapture.format}</span>
                    <span aria-hidden="true">·</span>
                    <Timestamp value={selectedCapture.observedAt} />
                    <span aria-hidden="true">·</span>
                    <span className="font-mono wrap-anywhere select-text">{hit.url}</span>
                  </>
                ) : (
                  <>
                    <span className="font-mono wrap-anywhere select-text">{hit.url}</span>
                    <span aria-hidden="true">·</span>
                    <span className="uppercase">{hit.format}</span>
                    <span aria-hidden="true">·</span>
                    <span>{count(hit.captures, "capture")}</span>
                    <span aria-hidden="true">·</span>
                    <Timestamp value={hit.observedAt} />
                  </>
                )}
              </p>
            </div>
            <CaptureMenu
              scope={scope}
              site={hit.site}
              url={hit.url}
              capture={selectedCapture}
              refreshTick={refreshTick}
            />
          </div>

          {coverage && coverage.uncertain && (
            <p role="status" className="flex items-center gap-1.5 text-xs text-warning-foreground">
              <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
              <span>{coverage.text}</span>
            </p>
          )}

          <div role="tablist" aria-label="Page views" className="inline-flex w-fit items-center gap-1 rounded-[var(--control-radius)] bg-muted p-0.5">
            {PAGE_TABS.map((item) => {
              const selected = tab === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => onTabChange(item.id)}
                  className={`rounded-[calc(var(--control-radius)-1px)] px-3 py-1 text-xs font-medium transition-colors ${
                    selected
                      ? "bg-panel text-foreground shadow-xs dark:bg-selected"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>

        <div role="tabpanel" className="flex min-h-0 flex-1 flex-col overflow-auto p-5">
          {timeline.error ? (
            <div role="alert" className="space-y-2.5 text-xs">
              <p className="font-medium text-destructive-foreground">Could not load capture history</p>
              <p className="font-mono text-muted-foreground wrap-anywhere select-text">{timeline.error}</p>
              <Button type="button" size="xs" variant="outline" onClick={timeline.retry}>
                Try again
              </Button>
            </div>
          ) : timeline.isLoading && !selectedCapture ? (
            <div role="status" className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
              <Loader2 className="size-4 animate-spin" aria-hidden="true" />
              <span>Loading capture…</span>
            </div>
          ) : !selectedCapture ? (
            <p className="text-xs text-muted-foreground">
              {timeline.indexingUncertain
                ? "No captures ready yet. Check indexing before ruling out this page."
                : "No captures found for this URL."}
            </p>
          ) : renderTab ? (
            renderTab({ scope, hit, capture: selectedCapture, tab, onOpenUrl })
          ) : tab === "content" ? (
            <ContentView
              scope={scope}
              site={hit.site}
              url={hit.url}
              capture={selectedCapture}
              onOpenUrl={onOpenUrl}
              refreshTick={refreshTick}
            />
          ) : tab === "links" ? (
            <LinksView
              scope={scope}
              hit={hit}
              capture={selectedCapture}
              onOpenUrl={onOpenUrl}
              refreshTick={refreshTick}
            />
          ) : (
            <RowsView
              scope={scope}
              hit={hit}
              capture={selectedCapture}
              refreshTick={refreshTick}
            />
          )}
        </div>
      </section>
    </div>
  );
}
