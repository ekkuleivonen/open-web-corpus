import { useQueryClient } from "@tanstack/react-query";
import { type KeyboardEvent, type ReactNode, type RefObject, useId, useRef, useState } from "react";
import { useOptionalResearch } from "@/app/research";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { StateDot, type Tone } from "@/components/state-dot";
import { CoverageStamp } from "@/components/tile-meters";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import { buildBrowseContextChip } from "@/features/agent/state";
import type { OmniboxHit, QueryResult, Scope } from "@/lib/control";
import { count } from "@/lib/text";
import { AddToView, type RecordRequest } from "./add-to-view";
import { CaptureMenu } from "./capture-menu";
import { ContentView } from "./content-view";
import type { BrowseFetchOptions } from "./fetch-now";
import { type CoverageSummary, type PageTab, displayTitle, formatHttpStatus } from "./history";
import { LinksView } from "./links-view";
import type { Pick } from "./record";
import { RowsView } from "./rows-view";
import { type TimelineCapture, defaultCapture } from "./sql";
import { useHighlight } from "./use-highlight";
import { TimelineRail, timelineQueryKey, useTimeline } from "./timeline";

export type { PageTab };

const PAGE_TABS: readonly { id: PageTab; label: string }[] = [
  { id: "content", label: "Content" },
  { id: "links", label: "Links" },
  { id: "rows", label: "Rows" },
];

function formatStatus(capture: TimelineCapture): { tone: Tone; label: string } {
  if (capture.httpStatus === null) {
    return { tone: "warning", label: "No response" };
  }
  const label = formatHttpStatus(capture.httpStatus);
  if (capture.change === "flagged") {
    return { tone: "warning", label };
  }
  return {
    tone: capture.httpStatus >= 200 && capture.httpStatus < 300 ? "success" : "info",
    label,
  };
}

export type PageTabProps = {
  scope: Scope;
  hit: OmniboxHit;
  capture: TimelineCapture;
  tab: PageTab;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
};

export type RecordPage = {
  url: string;
  site: string;
  title: string | null;
  captureId: string;
  observedAt: string;
};

export type PageViewProps = {
  scope: Scope;
  hit: OmniboxHit;
  coverage?: CoverageSummary;
  tab: PageTab;
  fetchOptions?: BrowseFetchOptions;
  onTabChange: (tab: PageTab) => void;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  onRefresh: () => void;
  onFindRecord?: (page: RecordPage, request: RecordRequest) => void;
  renderTimeline?: (props: {
    scope: Scope;
    hit: OmniboxHit;
    captures: TimelineCapture[];
    selectedCapture: TimelineCapture | null;
    onSelectCapture: (captureId: string) => void;
  }) => ReactNode;
  renderTab?: (props: PageTabProps) => ReactNode;
};

function PickedOnPage({
  scope,
  site,
  content,
  row,
  onFind,
  onRowDone,
}: {
  scope: Scope;
  site: string;
  content: RefObject<HTMLElement | null>;
  row: Pick | null;
  onFind: (request: RecordRequest) => void;
  onRowDone: () => void;
}) {
  const keep = useRef(false);
  const { pick, drop } = useHighlight(content, keep);
  const current = pick ?? row;
  if (!current) return null;
  const close = () => {
    keep.current = false;
    drop();
    onRowDone();
  };
  return (
    <AddToView
      scope={scope}
      site={site}
      pick={current}
      keep={keep}
      onClose={close}
      onFind={(request) => {
        close();
        onFind(request);
      }}
    />
  );
}

export function PageView({
  scope,
  hit,
  coverage,
  tab,
  fetchOptions,
  onTabChange,
  onOpenUrl,
  onRefresh,
  onFindRecord,
  renderTimeline,
  renderTab,
}: PageViewProps) {
  const research = useOptionalResearch();
  const queryClient = useQueryClient();
  const idPrefix = useId();
  const [refreshTick, setRefreshTick] = useState(0);
  const targetKey = `${scope.generation}:${scope.networkId}:${hit.site}:${hit.url}`;
  const [selection, setSelection] = useState<{ key: string; captureId: string | null }>({
    key: targetKey,
    captureId: null,
  });
  const contentRef = useRef<HTMLDivElement | null>(null);
  const [row, setRow] = useState<{ key: string; pick: Pick } | null>(null);
  const tabRefs = useRef<Partial<Record<PageTab, HTMLButtonElement | null>>>({});

  const timeline = useTimeline(scope, hit.site, hit.url, refreshTick);
  const preferredCapture = defaultCapture(timeline.captures);
  const activeSelectionId = selection.key === targetKey ? selection.captureId : null;
  const selectedCapture =
    (activeSelectionId ? timeline.captures.find((item) => item.id === activeSelectionId) : null) ??
    preferredCapture;

  const pickKey = `${targetKey}:${selectedCapture?.id ?? ""}:${tab}`;

  function handleSelectCapture(captureId: string) {
    setSelection({ key: targetKey, captureId });
  }

  function handleFetchComplete(captureId: string, result: QueryResult) {
    const nextTick = refreshTick + 1;
    queryClient.setQueryData(timelineQueryKey(scope, hit.site, hit.url, 0, nextTick), result);
    setRefreshTick(nextTick);
    setSelection({ key: targetKey, captureId });
  }

  function handleRefreshAll() {
    setRefreshTick((value) => value + 1);
    onRefresh();
  }

  function handleTabKeyDown(event: KeyboardEvent<HTMLButtonElement>, currentIndex: number) {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") {
      nextIndex = (currentIndex + 1) % PAGE_TABS.length;
    } else if (event.key === "ArrowLeft") {
      nextIndex = (currentIndex - 1 + PAGE_TABS.length) % PAGE_TABS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = PAGE_TABS.length - 1;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    const nextTab = PAGE_TABS[nextIndex].id;
    onTabChange(nextTab);
    tabRefs.current[nextTab]?.focus();
  }

  const status = selectedCapture ? formatStatus(selectedCapture) : null;
  const heading = displayTitle(hit.title, hit.url);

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
          site={hit.site}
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
          fetchOptions={fetchOptions ?? research?.browseFetchOptions}
          onSelectCapture={handleSelectCapture}
          onLoadMore={timeline.loadMore}
          onRetry={timeline.retry}
          onRefresh={handleRefreshAll}
          onFetchComplete={handleFetchComplete}
        />
      )}

      <section className="flex min-w-0 flex-1 flex-col overflow-hidden">
        <div className="flex shrink-0 flex-col border-b px-4 pt-3 pb-0">
          <div className="flex items-center justify-between gap-3">
            <h1
              title={hit.title || hit.url}
              className="min-w-0 truncate text-[13px] leading-tight font-semibold text-foreground select-text"
            >
              {heading}
            </h1>
            <div className="flex shrink-0 items-center gap-1.5">
              {research && (
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  onClick={(event) =>
                    research.openAgent({
                      contexts: [
                        buildBrowseContextChip({
                          url: hit.url,
                          site: hit.site,
                          title: hit.title,
                          captureId: selectedCapture?.id ?? null,
                          observedAt: selectedCapture?.observedAt ?? hit.observedAt,
                        }),
                      ],
                      newResearch: event.metaKey || event.ctrlKey,
                    })
                  }
                >
                  <AgentIcon />
                  Ask Agent
                </Button>
              )}
              <CaptureMenu
                scope={scope}
                site={hit.site}
                url={hit.url}
                capture={selectedCapture}
                refreshTick={refreshTick}
              />
            </div>
          </div>

          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5">
            <p className="type-telemetry flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[11px] text-muted-foreground">
              {selectedCapture && status ? (
                <>
                  <span className="type-tag font-semibold text-foreground">
                    <StateDot tone={status.tone} />
                    <span>{status.label}</span>
                  </span>
                  <span aria-hidden="true" className="text-muted-foreground/45">·</span>
                  <span className="type-tag text-muted-foreground uppercase tracking-[0.06em]">{selectedCapture.format}</span>
                  <span aria-hidden="true" className="text-muted-foreground/45">·</span>
                  <Timestamp value={selectedCapture.observedAt} />
                  {preferredCapture && selectedCapture.id !== preferredCapture.id && (() => {
                    const selectedIdx = timeline.captures.findIndex((c) => c.id === selectedCapture.id);
                    const preferredIdx = timeline.captures.findIndex((c) => c.id === preferredCapture.id);
                    const isNewerAttempt = selectedIdx >= 0 && preferredIdx >= 0 && selectedIdx < preferredIdx;
                    return (
                      <>
                        <span aria-hidden="true" className="text-muted-foreground/45">·</span>
                        <button
                          type="button"
                          onClick={() => handleSelectCapture(preferredCapture.id)}
                          className="inline-flex items-center gap-1 rounded-full border border-warning/40 bg-warning/10 px-2 py-px font-sans text-[11px] font-medium text-warning-foreground hover:bg-warning/20"
                        >
                          {isNewerAttempt ? "Newer attempt · Show saved page" : "Older capture · Jump to latest"}
                        </button>
                      </>
                    );
                  })()}
                </>
              ) : (
                <>
                  <span className="type-tag text-muted-foreground uppercase tracking-[0.06em]">{hit.format}</span>
                  <span aria-hidden="true" className="text-muted-foreground/45">·</span>
                  <span>{count(hit.captures, "capture")}</span>
                  <span aria-hidden="true" className="text-muted-foreground/45">·</span>
                  <Timestamp value={hit.observedAt} />
                </>
              )}
            </p>
            {coverage && (
              <div role="status" className="shrink-0">
                <CoverageStamp metrics={coverage.metrics} />
              </div>
            )}
          </div>

          <div role="tablist" aria-label="Page views" className="mt-1.5 flex items-center gap-4">
            {PAGE_TABS.map((item, index) => {
              const selected = tab === item.id;
              return (
                <button
                  key={item.id}
                  ref={(node) => {
                    tabRefs.current[item.id] = node;
                  }}
                  id={`${idPrefix}-page-tab-${item.id}`}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  aria-controls={`${idPrefix}-page-panel-${item.id}`}
                  tabIndex={selected ? 0 : -1}
                  onClick={() => onTabChange(item.id)}
                  onKeyDown={(event) => handleTabKeyDown(event, index)}
                  className={`relative -mb-px flex h-8 items-center border-b-2 px-0.5 text-xs transition-colors ${
                    selected
                      ? "border-foreground font-semibold text-foreground"
                      : "border-transparent font-medium text-muted-foreground hover:border-border hover:text-foreground"
                  }`}
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>

        <div
          ref={contentRef}
          id={`${idPrefix}-page-panel-${tab}`}
          role="tabpanel"
          aria-labelledby={`${idPrefix}-page-tab-${tab}`}
          className="flex min-h-0 flex-1 flex-col overflow-hidden"
        >
          {timeline.error ? (
            <div role="alert" className="space-y-2.5 p-6 text-xs">
              <p className="font-medium text-destructive-foreground">Could not load capture history</p>
              <p className="font-mono text-muted-foreground wrap-anywhere select-text">{timeline.error}</p>
              <Button type="button" size="xs" variant="outline" onClick={timeline.retry}>
                Try again
              </Button>
            </div>
          ) : timeline.isLoading && !selectedCapture ? (
            <div role="status" className="flex items-center gap-2 p-6 text-xs text-muted-foreground">
              <LoadingTiles />
              <span>Loading capture…</span>
            </div>
          ) : !selectedCapture ? (
            <p className="p-6 text-xs text-muted-foreground">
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
              onPick={onFindRecord ? (pick) => setRow(pick && { key: pickKey, pick }) : undefined}
            />
          )}
        </div>
        {onFindRecord && selectedCapture && (
          <PickedOnPage
            key={pickKey}
            scope={scope}
            site={hit.site}
            content={contentRef}
            row={row?.key === pickKey ? row.pick : null}
            onRowDone={() => setRow(null)}
            onFind={(request) =>
              onFindRecord(
                {
                  url: hit.url,
                  site: hit.site,
                  title: hit.title,
                  captureId: selectedCapture.id,
                  observedAt: selectedCapture.observedAt,
                },
                request,
              )
            }
          />
        )}
      </section>
    </div>
  );
}
