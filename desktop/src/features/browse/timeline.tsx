import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Loader2, Plus, RefreshCw } from "lucide-react";
import { useState } from "react";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import { control, type Scope } from "@/lib/control";
import { useFetchNow } from "./fetch-now";
import {
  TIMELINE_PAGE_SIZE,
  type TimelineCapture,
  parseTimelineCapture,
  timelineSql,
} from "./sql";

type TimelinePage = {
  captures: TimelineCapture[];
  coverage: string;
  indexingUncertain: boolean;
};

export type TimelineState = {
  captures: TimelineCapture[];
  hasMore: boolean;
  isLoading: boolean;
  isLoadingMore: boolean;
  error: string | null;
  coverage: string | null;
  indexingUncertain: boolean;
  loadMore: () => void;
  retry: () => void;
  refresh: () => void;
};

export function captureSummaryLabel(capture: TimelineCapture, defaultCaptureId: string | null): string {
  if (capture.change === "flagged") {
    if (capture.redirectUrl) {
      return capture.httpStatus !== null ? `${capture.httpStatus} · Redirect` : "Redirect";
    }
    if (capture.httpStatus === null) {
      return capture.flags.length > 0 ? `No response · ${capture.flags.join(", ")}` : "No response";
    }
    return capture.flags.length > 0 ? `${capture.httpStatus} · ${capture.flags.join(", ")}` : `HTTP ${capture.httpStatus}`;
  }
  if (capture.change === "same") return "Same";
  if (capture.change === "first") return "First";
  return capture.id === defaultCaptureId ? "Latest" : "Changed";
}

export function useTimeline(scope: Scope, site: string, url: string, refreshTick: number): TimelineState {
  const targetKey = `${scope.generation}:${scope.networkId}:${site}:${url}:${refreshTick}`;
  const [paging, setPaging] = useState<{
    key: string;
    offset: number;
    pages: Record<number, TimelinePage>;
  }>({ key: targetKey, offset: 0, pages: {} });

  const active = paging.key === targetKey ? paging : { key: targetKey, offset: 0, pages: {} };
  const sql = timelineSql(site, url, active.offset);

  const query = useQuery({
    queryKey: ["browse", "timeline", scope.generation, scope.networkId, site, url, active.offset, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });

  const previousOffsets = Object.keys(active.pages)
    .map(Number)
    .filter((item) => item < active.offset)
    .sort((a, b) => a - b);

  const previousPages = previousOffsets.map((item) => active.pages[item]);
  const previousCaptures = previousPages.flatMap((page) => page.captures);

  if (query.isError) {
    return {
      captures: [],
      hasMore: false,
      isLoading: false,
      isLoadingMore: false,
      error: query.error instanceof Error ? query.error.message : String(query.error),
      coverage: null,
      indexingUncertain: false,
      loadMore: () => {},
      retry: () => {
        void query.refetch();
      },
      refresh: () => {
        void query.refetch();
      },
    };
  }

  const currentRows = query.isSuccess ? query.data.rows : [];
  const currentCaptures = query.isSuccess
    ? currentRows.slice(0, TIMELINE_PAGE_SIZE).map(parseTimelineCapture)
    : [];
  const hasMore = query.isSuccess && currentRows.length > TIMELINE_PAGE_SIZE;
  const captures = [...previousCaptures, ...currentCaptures];
  const indexingUncertain =
    previousPages.some((page) => page.indexingUncertain) ||
    Boolean(query.isSuccess && query.data.indexingUncertain);
  const coverage = query.isSuccess
    ? query.data.coverage
    : previousPages.at(-1)?.coverage ?? null;

  function loadMore() {
    if (!query.isSuccess || !hasMore) return;
    const nextPage: TimelinePage = {
      captures: currentCaptures,
      coverage: query.data.coverage,
      indexingUncertain: query.data.indexingUncertain,
    };
    setPaging({
      key: targetKey,
      offset: active.offset + TIMELINE_PAGE_SIZE,
      pages: { ...active.pages, [active.offset]: nextPage },
    });
  }

  return {
    captures,
    hasMore,
    isLoading: active.offset === 0 && query.isPending,
    isLoadingMore: active.offset > 0 && (query.isPending || query.isFetching),
    error: null,
    coverage,
    indexingUncertain,
    loadMore,
    retry: () => {
      void query.refetch();
    },
    refresh: () => {
      void query.refetch();
    },
  };
}

export type TimelineRailProps = {
  scope: Scope;
  url: string;
  captures: TimelineCapture[];
  selectedCaptureId: string | null;
  defaultCaptureId: string | null;
  hasMore: boolean;
  isLoading: boolean;
  isLoadingMore: boolean;
  error: string | null;
  coverage: string | null;
  indexingUncertain: boolean;
  onSelectCapture: (captureId: string) => void;
  onLoadMore: () => void;
  onRetry: () => void;
  onRefresh: () => void;
  onFetchComplete?: () => void;
};

function dotClass(change: TimelineCapture["change"]): string {
  if (change === "flagged") return "bg-warning";
  if (change === "same") return "border-2 border-info bg-background";
  return "bg-info";
}

export function TimelineRail({
  scope,
  url,
  captures,
  selectedCaptureId,
  defaultCaptureId,
  hasMore,
  isLoading,
  isLoadingMore,
  error,
  coverage,
  indexingUncertain,
  onSelectCapture,
  onLoadMore,
  onRetry,
  onRefresh,
  onFetchComplete,
}: TimelineRailProps) {
  const fetchState = useFetchNow(scope, url, onFetchComplete);

  return (
    <aside className="flex w-56 shrink-0 flex-col border-r bg-panel" aria-label="Capture timeline">
      <div className="border-b px-3.5 py-2.5">
        <h2 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">Timeline</h2>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-3">
        <div className="relative pl-6">
          {captures.length > 0 && (
            <div aria-hidden="true" className="absolute top-6 -bottom-3 left-[9px] border-l border-dashed border-border" />
          )}
          <span
            aria-hidden="true"
            className="absolute top-1.5 left-0 flex size-5 items-center justify-center rounded-full border border-dashed border-input bg-background text-muted-foreground"
          >
            <Plus className="size-3" />
          </span>
          <button
            type="button"
            disabled={fetchState.isPending}
            onClick={() => void fetchState.fetchNow()}
            className="flex w-full items-center justify-center gap-1.5 rounded-[var(--control-radius)] border border-dashed border-input bg-background/60 px-2.5 py-1.5 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:pointer-events-none disabled:opacity-50"
          >
            {fetchState.isPending ? "Requesting…" : "Fetch now"}
          </button>
        </div>

        {fetchState.requested && (
          <div role="status" className="space-y-1.5 rounded-[var(--control-radius)] border bg-background px-2.5 py-2 text-[11px]">
            <p className="text-success-foreground">Fetch requested.</p>
            <Button type="button" size="xs" variant="outline" onClick={onRefresh} className="w-full">
              <RefreshCw />
              Refresh
            </Button>
          </div>
        )}

        {fetchState.error && (
          <p role="alert" className="px-1 text-[11px] text-destructive-foreground select-text">
            {fetchState.error}
          </p>
        )}

        {indexingUncertain && coverage && (
          <p role="status" className="flex items-start gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-2 py-1.5 text-[11px] text-warning-foreground">
            <AlertTriangle className="mt-0.5 size-3 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">{coverage}</span>
          </p>
        )}

        {error ? (
          <div role="alert" className="space-y-2 rounded-[var(--control-radius)] border border-destructive/40 bg-background p-2.5 text-xs">
            <p className="font-medium text-destructive-foreground">Could not load timeline</p>
            <p className="font-mono text-[11px] text-muted-foreground wrap-anywhere select-text">{error}</p>
            <Button type="button" size="xs" variant="outline" onClick={onRetry} className="w-full">
              Try again
            </Button>
          </div>
        ) : isLoading ? (
          <div role="status" className="flex items-center gap-2 px-1 py-2 text-xs text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
            <span>Loading captures…</span>
          </div>
        ) : captures.length === 0 ? (
          <p className="px-1 py-2 text-xs text-muted-foreground">
            {indexingUncertain ? "No captures ready yet. Check indexing progress." : "No captures found for this URL."}
          </p>
        ) : (
          <div className="space-y-2">
            <ul className="relative space-y-0.5">
              <div aria-hidden="true" className="absolute top-3 bottom-3 left-[9px] w-px bg-border" />
              {captures.map((capture) => {
                const selected = capture.id === selectedCaptureId;
                const summary = captureSummaryLabel(capture, defaultCaptureId);
                return (
                  <li key={capture.id} className="relative pl-6">
                    <span
                      aria-hidden="true"
                      data-timeline-dot={capture.change}
                      className={`absolute top-2.5 left-[4px] size-2.5 rounded-full ${dotClass(capture.change)}`}
                    />
                    <button
                      type="button"
                      aria-pressed={selected}
                      onClick={() => onSelectCapture(capture.id)}
                      className={`flex w-full flex-col gap-0.5 rounded-[var(--control-radius)] px-2 py-1.5 text-left transition-colors ${
                        selected
                          ? "bg-selected text-foreground"
                          : "text-foreground/90 hover:bg-accent"
                      }`}
                    >
                      <span className="text-xs font-medium">
                        <Timestamp value={capture.observedAt} short />
                      </span>
                      <span
                        className={`text-[11px] wrap-anywhere ${
                          capture.change === "flagged" ? "text-warning-foreground" : "text-muted-foreground"
                        }`}
                      >
                        {summary}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>

            {hasMore && (
              <Button
                type="button"
                size="xs"
                variant="outline"
                disabled={isLoadingMore}
                onClick={onLoadMore}
                className="w-full"
              >
                {isLoadingMore ? "Loading…" : "Load more"}
              </Button>
            )}
          </div>
        )}
      </div>
    </aside>
  );
}
