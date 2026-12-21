import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Loader2, Plus, RefreshCw } from "lucide-react";
import { useState } from "react";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { Button } from "@/components/ui/button";
import { control, type Scope } from "@/lib/control";
import { useFetchNow } from "./fetch-now";
import { formatSqlCoverage } from "./history";
import {
  TIMELINE_PAGE_SIZE,
  type TimelineCapture,
  parseTimelineCapture,
  timelineSql,
} from "./sql";

const TIMELINE_WIDTH = { initial: 224, min: 180, max: 320 };

const utcSameYear = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  hour: "2-digit",
  minute: "2-digit",
  timeZone: "UTC",
});

const utcWithYear = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  timeZone: "UTC",
});

const utcFull = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  timeZone: "UTC",
  timeZoneName: "short",
});

function captureYearUtc(value: string): number | null {
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? new Date(parsed).getUTCFullYear() : null;
}

export function formatTimelineTimestamp(value: string, includeYear: boolean): { text: string; title: string } {
  const parsed = Date.parse(value);
  if (!Number.isFinite(parsed)) {
    return { text: value, title: value };
  }
  return {
    text: (includeYear ? utcWithYear : utcSameYear).format(parsed),
    title: utcFull.format(parsed),
  };
}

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

const FLAG_LABELS: readonly [string, string][] = [
  ["blocked", "Blocked"],
  ["captcha", "Captcha"],
  ["challenge", "Challenge"],
  ["rate_limited", "Rate limited"],
  ["login_wall", "Sign-in wall"],
  ["refused", "Refused"],
  ["timeout", "Timed out"],
  ["truncated", "Truncated"],
];

function humanFlagReason(capture: TimelineCapture): string | null {
  for (const [flag, label] of FLAG_LABELS) {
    if (capture.flags.includes(flag)) return label;
  }
  if (capture.httpStatus === 429) return "Too many requests";
  if (capture.httpStatus === 403) return "Forbidden";
  if (capture.httpStatus === 404) return "Not found";
  if (capture.httpStatus !== null && capture.httpStatus >= 500) return "Server error";
  if (capture.httpStatus !== null && capture.httpStatus >= 400) return "Client error";
  return null;
}

export function captureSummaryLabel(capture: TimelineCapture, defaultCaptureId: string | null): string {
  if (capture.change === "flagged") {
    if (capture.redirectUrl) {
      return capture.httpStatus !== null ? `${capture.httpStatus} · Redirect` : "Redirect";
    }
    if (capture.httpStatus === null) {
      return "No response";
    }
    const reason = humanFlagReason(capture);
    return reason ? `${capture.httpStatus} · ${reason}` : `HTTP ${capture.httpStatus}`;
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
  const coverageSummary = formatSqlCoverage([
    ...previousPages.map((page) => ({ coverage: page.coverage, indexingUncertain: page.indexingUncertain })),
    query.isSuccess ? query.data : undefined,
  ]);
  const indexingUncertain = Boolean(coverageSummary?.uncertain);
  const coverage = coverageSummary?.text ?? null;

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

function dotClass(change: TimelineCapture["change"], selected: boolean): string {
  if (change === "flagged") return "bg-warning";
  if (change === "same") {
    return selected ? "border-2 border-info bg-selected" : "border-2 border-info bg-panel";
  }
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
  const { size: width, resize, commit, reset } = useResizableSize("browse-timeline", TIMELINE_WIDTH);
  const fetchState = useFetchNow(scope, url, onFetchComplete);
  const newestYear = captures.length > 0 ? captureYearUtc(captures[0].observedAt) : null;
  const hasInterveningBanner = Boolean(
    fetchState.requested || fetchState.error || (indexingUncertain && coverage),
  );
  const connectFetchToFirst = captures.length > 0 && !hasInterveningBanner && !error && !isLoading;

  return (
    <aside
      style={{ width }}
      className="relative flex shrink-0 flex-col border-r bg-panel"
      aria-label="Capture timeline"
    >
      <ResizeHandle
        edge="right"
        size={width}
        onResize={resize}
        onCommit={commit}
        onReset={reset}
        label="Resize timeline"
      />
      <div className="px-3.5 pt-3 pb-1.5">
        <h2 className="text-[11px] font-medium text-muted-foreground">Timeline · UTC</h2>
      </div>
      <div className="flex min-h-0 flex-1 flex-col overflow-auto px-2 pb-3">
        <button
          type="button"
          disabled={fetchState.isPending}
          onClick={() => void fetchState.fetchNow()}
          className="grid w-full grid-cols-[20px_1fr] items-center gap-x-2 rounded-[var(--control-radius)] px-1.5 py-1.5 text-left text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:pointer-events-none disabled:opacity-50"
        >
          <span className="relative flex self-stretch items-center justify-center">
            {connectFetchToFirst && (
              <span
                aria-hidden="true"
                className="pointer-events-none absolute top-1/2 -bottom-1.5 left-1/2 -translate-x-1/2 border-l border-dashed border-border"
              />
            )}
            <span
              aria-hidden="true"
              className="relative z-10 flex size-[18px] items-center justify-center rounded-full border border-dashed border-input bg-panel text-muted-foreground"
            >
              <Plus className="size-3" />
            </span>
          </span>
          <span className="truncate">{fetchState.isPending ? "Requesting…" : "Fetch now"}</span>
        </button>

        {fetchState.requested && (
          <div
            role="status"
            className="my-2 space-y-1.5 rounded-[var(--control-radius)] border bg-background px-2.5 py-2 text-[11px]"
          >
            <p className="text-success-foreground">Fetch requested.</p>
            <Button type="button" size="xs" variant="outline" onClick={onRefresh} className="w-full">
              <RefreshCw />
              Refresh
            </Button>
          </div>
        )}

        {fetchState.error && (
          <p role="alert" className="my-1.5 px-1.5 text-[11px] text-destructive-foreground select-text">
            {fetchState.error}
          </p>
        )}

        {indexingUncertain && coverage && (
          <p
            role="status"
            className="my-1.5 flex items-start gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-2 py-1.5 text-[11px] text-warning-foreground"
          >
            <AlertTriangle className="mt-0.5 size-3 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">{coverage}</span>
          </p>
        )}

        {error ? (
          <div
            role="alert"
            className="mt-2 space-y-2 rounded-[var(--control-radius)] border border-destructive/40 bg-background p-2.5 text-xs"
          >
            <p className="font-medium text-destructive-foreground">Could not load timeline</p>
            <p className="font-mono text-[11px] text-muted-foreground wrap-anywhere select-text">{error}</p>
            <Button type="button" size="xs" variant="outline" onClick={onRetry} className="w-full">
              Try again
            </Button>
          </div>
        ) : isLoading ? (
          <div role="status" className="mt-2 flex items-center gap-2 px-2 py-2 text-xs text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
            <span>Loading captures…</span>
          </div>
        ) : captures.length === 0 ? (
          <p className="mt-2 px-2 py-2 text-xs text-muted-foreground">
            {indexingUncertain ? "No captures ready yet. Check indexing progress." : "No captures found for this URL."}
          </p>
        ) : (
          <div className="flex flex-col">
            <ul>
              {captures.map((capture, index) => {
                const selected = capture.id === selectedCaptureId;
                const summary = captureSummaryLabel(capture, defaultCaptureId);
                const year = captureYearUtc(capture.observedAt);
                const showYear = year !== null && newestYear !== null && year !== newestYear;
                const formatted = formatTimelineTimestamp(capture.observedAt, showYear);
                const isFirst = index === 0;
                const isLast = index === captures.length - 1;
                return (
                  <li key={capture.id}>
                    <button
                      type="button"
                      aria-pressed={selected}
                      onClick={() => onSelectCapture(capture.id)}
                      className={`grid w-full grid-cols-[20px_1fr] gap-x-2 rounded-[var(--control-radius)] px-1.5 py-1.5 text-left transition-colors ${
                        selected
                          ? "bg-selected text-foreground"
                          : "text-foreground/90 hover:bg-accent"
                      }`}
                    >
                      <span className="relative flex justify-center self-stretch">
                        {isFirst && connectFetchToFirst && (
                          <span
                            aria-hidden="true"
                            className="pointer-events-none absolute -top-1.5 left-1/2 h-[15px] -translate-x-1/2 border-l border-dashed border-border"
                          />
                        )}
                        {!isFirst && (
                          <span
                            aria-hidden="true"
                            className="pointer-events-none absolute -top-1.5 left-1/2 h-[15px] w-px -translate-x-1/2 bg-border"
                          />
                        )}
                        {!isLast && (
                          <span
                            aria-hidden="true"
                            className="pointer-events-none absolute top-[9px] -bottom-1.5 left-1/2 w-px -translate-x-1/2 bg-border"
                          />
                        )}
                        <span
                          aria-hidden="true"
                          data-timeline-dot={capture.change}
                          className={`relative z-10 mt-[5px] size-2 shrink-0 rounded-full ${dotClass(capture.change, selected)}`}
                        />
                      </span>
                      <span className="flex min-w-0 flex-col gap-0.5">
                        <time
                          dateTime={capture.observedAt}
                          title={formatted.title}
                          className={`font-sans text-xs tabular-nums ${selected ? "font-semibold" : "font-medium"}`}
                        >
                          {formatted.text}
                        </time>
                        <span
                          className={`text-[11px] wrap-anywhere ${
                            capture.change === "flagged" ? "text-warning-foreground" : "text-muted-foreground"
                          }`}
                        >
                          {summary}
                        </span>
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>

            {hasMore && (
              <div className="mt-2 px-1">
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
              </div>
            )}
          </div>
        )}
      </div>
    </aside>
  );
}
