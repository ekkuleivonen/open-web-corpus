import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowUpRight,
  BarChart3,
  ChevronDown,
  Eye,
  EyeOff,
  Globe,
  Layers,
  SquareTerminal,
  Table2,
  Workflow,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { LoadingTiles } from "@/components/loading-progress";
import { CrawlTileMeter } from "@/components/tile-meters";
import { Button } from "@/components/ui/button";
import { CrawlRequestRow } from "@/features/agent/crawl-request";
import { crawlCounts, crawlLabel } from "@/features/crawls/history";
import { crawlStatusQueryKey, isCrawlActiveStatus, resumeTitle } from "@/features/agent/crawl-watch";
import type { AgentOutputs, OutputCrawlEntry } from "@/features/agent/state";
import type { VisualKind } from "@/features/agent/visual-spec";
import { control, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

const VISIBLE_SQL_LIMIT = 2;

export type OutputsIslandProps = {
  outputs: AgentOutputs;
  scope: Scope;
  onJumpTo: (itemId: string) => void;
  onOpenSql: (sql: string) => void;
  onOpenCrawls: () => void;
  onToggleCrawlWatch: (itemId: string) => void;
};

function VisualKindIcon({ kind }: { kind: VisualKind }) {
  if (kind === "map") return <Globe className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />;
  if (kind === "table") return <Table2 className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />;
  return <BarChart3 className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />;
}

function CrawlOutputRow({
  entry,
  scope,
  onJumpTo,
  onOpenCrawls,
  onToggleWatch,
}: {
  entry: OutputCrawlEntry;
  scope: Scope;
  onJumpTo: () => void;
  onOpenCrawls: () => void;
  onToggleWatch: () => void;
}) {
  const statusQuery = useQuery({
    queryKey: crawlStatusQueryKey(scope, entry.crawlKey ?? ""),
    queryFn: () => control.crawlStatus(scope, entry.crawlKey!),
    enabled: false,
  });

  const live = statusQuery.data === "statusLost" ? null : statusQuery.data;
  const isActive =
    entry.state === "accepted" && (live === undefined || (live !== null && isCrawlActiveStatus(live)));
  const label = entry.crawlKey ?? entry.pattern;
  const canToggleWatch =
    isActive && Boolean(entry.crawlKey) && entry.watch !== "none";
  const watching = entry.watch === "watching";

  let tone: "info" | "success" | "error" = "info";
  let metaText: string;
  let detail: string | undefined;
  let counts: { collected: number; ready: number; lastKnown: boolean } | null = null;

  if (entry.state === "failed") {
    tone = "error";
    metaText = "Failed";
  } else if (entry.state === "statusLost") {
    tone = "error";
    metaText = entry.message ?? "Status lost";
  } else if (entry.state === "gone") {
    tone = "error";
    metaText = entry.message ?? "No computer has this crawl any more.";
  } else if (live) {
    tone = isCrawlActiveStatus(live) ? "info" : "success";
    metaText = live.state === "waiting" || live.state === "gone" ? crawlLabel(live) : "";
    detail = `${crawlLabel(live)} · ${crawlCounts(live, statusQuery.isError)}`;
    counts = {
      collected: live.captures,
      ready: live.ready_captures,
      lastKnown: statusQuery.isError || live.last_known || live.ready_last_known,
    };
  } else if (entry.state === "finished") {
    tone = "success";
    if (entry.captured !== null && entry.captured !== undefined) {
      metaText = "";
      detail = entry.capped ? "Limit reached" : "Finished";
      counts = { collected: entry.captured, ready: entry.captured, lastKnown: false };
    } else {
      metaText = entry.message ?? "Finished";
    }
  } else {
    tone = "info";
    metaText = "Collecting";
  }

  return (
    <li className="flex items-center gap-1 rounded-lg transition-colors hover:bg-accent/70">
      <button
        type="button"
        onClick={onJumpTo}
        className="flex min-w-0 flex-1 items-start gap-3 px-2.5 py-2 text-left text-[13px]"
      >
        {entry.state === "failed" ? (
          <AlertTriangle className="mt-0.5 size-4 shrink-0 text-destructive-foreground" aria-hidden="true" />
        ) : isActive ? (
          <LoadingTiles className="mt-1" />
        ) : (
          <Workflow className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
        )}
        <span className="min-w-0 flex-1 space-y-1">
          <span className="type-telemetry block truncate text-[11.5px] font-medium text-foreground" title={label}>
            {label}
          </span>
          {entry.state !== "failed" && (live || (entry.state === "finished" && entry.captured !== null && entry.captured !== undefined)) && (
            <CrawlTileMeter
              indexed={live ? live.ready_captures : (entry.captured ?? 0)}
              awaiting={live ? live.captures - live.ready_captures : 0}
              captured={live ? live.captures : (entry.captured ?? 0)}
              places={live?.places}
              limit={live?.limit ?? entry.limit}
              active={isActive}
              tiles={16}
              size="sm"
              className="flex"
            />
          )}
          <span title={detail} className="type-telemetry flex items-center gap-1.5 text-[10.5px] text-muted-foreground">
            {tone !== "info" && (
              <span
                aria-hidden="true"
                className={`inline-block size-1.5 shrink-0 rounded-[1.5px] ${
                  tone === "success" ? "bg-success" : "bg-destructive"
                }`}
              />
            )}
            <span className="wrap-anywhere">
              {metaText}
              {metaText && counts && " · "}
              {counts && (
                <>
                  <span className="whitespace-nowrap">{formatNumber(counts.collected)} collected,</span>{" "}
                  <span className="whitespace-nowrap">{formatNumber(counts.ready)} ready</span>
                  {counts.lastKnown && " (last known)"}
                </>
              )}
            </span>
          </span>
        </span>
      </button>

      <div className="mr-1.5 flex shrink-0 items-center gap-1">
        {canToggleWatch && (
          <Button
            type="button"
            size="icon-xs"
            variant="ghost"
            aria-pressed={watching}
            aria-label={`Resume when done for ${label}`}
            title={resumeTitle(watching)}
            onClick={onToggleWatch}
            className={
              watching
                ? "text-info-foreground hover:bg-info/15 hover:text-info-foreground"
                : "text-muted-foreground/60 hover:text-foreground"
            }
          >
            {watching ? <Eye /> : <EyeOff />}
          </Button>
        )}
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          aria-label={`Open ${label} in Crawls`}
          title="View in Crawls"
          onClick={onOpenCrawls}
          className="text-muted-foreground hover:text-foreground"
        >
          <ArrowUpRight />
        </Button>
      </div>
    </li>
  );
}

function OutputsSections({
  outputs,
  scope,
  sqlExpanded,
  onToggleSqlExpanded,
  onJumpTo,
  onOpenSql,
  onOpenCrawls,
  onToggleCrawlWatch,
}: {
  outputs: AgentOutputs;
  scope: Scope;
  sqlExpanded: boolean;
  onToggleSqlExpanded: () => void;
  onJumpTo: (itemId: string) => void;
  onOpenSql: (sql: string) => void;
  onOpenCrawls: () => void;
  onToggleCrawlWatch: (itemId: string) => void;
}) {
  const crawlRequests = new Map<string, OutputCrawlEntry[]>();
  for (const entry of outputs.crawls) {
    crawlRequests.set(entry.toolCallId, [...(crawlRequests.get(entry.toolCallId) ?? []), entry]);
  }
  const orderedCrawls = [...crawlRequests.values()].reverse();
  const orderedSqls = [...outputs.sqls].reverse();
  const hiddenSqlCount = Math.max(0, orderedSqls.length - VISIBLE_SQL_LIMIT);
  const visibleSqls = sqlExpanded ? orderedSqls : orderedSqls.slice(0, VISIBLE_SQL_LIMIT);

  return (
    <div className="max-h-[min(32rem,70vh)] divide-y divide-border overflow-y-auto">
      {orderedCrawls.length > 0 && (
        <div className="p-2.5">
          <h3 className="type-label px-2.5 pb-1">Crawls</h3>
          <ul className="space-y-1">
            {orderedCrawls.map((entries) => {
              const jump = () => onJumpTo(entries[0].itemId);
              const rows = entries.map((entry) => (
                <CrawlOutputRow
                  key={entry.itemId}
                  entry={entry}
                  scope={scope}
                  onJumpTo={jump}
                  onOpenCrawls={onOpenCrawls}
                  onToggleWatch={() => onToggleCrawlWatch(entry.itemId)}
                />
              ));
              return entries.length === 1 ? (
                rows
              ) : (
                <CrawlRequestRow
                  key={entries[0].toolCallId}
                  crawls={entries}
                  scope={scope}
                  onJumpTo={jump}
                  onToggleWatch={(itemIds) => itemIds.forEach(onToggleCrawlWatch)}
                >
                  {rows}
                </CrawlRequestRow>
              );
            })}
          </ul>
        </div>
      )}

      {outputs.visuals.length > 0 && (
        <div className="p-2.5">
          <h3 className="type-label px-2.5 pb-1">Visuals</h3>
          <ul className="space-y-1">
            {outputs.visuals.map((entry) => (
              <li key={entry.itemId} className="flex items-center gap-1 rounded-lg transition-colors hover:bg-accent/70">
                <button
                  type="button"
                  onClick={() => onJumpTo(entry.itemId)}
                  className="flex min-w-0 flex-1 items-center gap-3 px-2.5 py-2 text-left text-[13px]"
                >
                  <VisualKindIcon kind={entry.kind} />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium text-foreground" title={entry.title}>
                      {entry.title}
                    </span>
                  </span>
                  {entry.uncertain && (
                    <AlertTriangle
                      className="size-3.5 shrink-0 text-warning-foreground"
                      aria-label="Partial coverage"
                    />
                  )}
                </button>
                <Button
                  type="button"
                  size="icon-xs"
                  variant="ghost"
                  aria-label={`Open SQL for ${entry.title}`}
                  title="Open in SQL"
                  onClick={() => onOpenSql(entry.sql)}
                  className="mr-1.5 shrink-0 text-muted-foreground hover:text-foreground"
                >
                  <ArrowUpRight />
                </Button>
              </li>
            ))}
          </ul>
        </div>
      )}

      {orderedSqls.length > 0 && (
        <div className="p-2.5">
          <h3 className="type-label px-2.5 pb-1">SQL</h3>
          <ul className="space-y-1">
            {visibleSqls.map((entry) => (
              <li key={entry.itemId} className="flex items-center gap-1 rounded-lg transition-colors hover:bg-accent/70">
                <button
                  type="button"
                  onClick={() => onJumpTo(entry.itemId)}
                  className="flex min-w-0 flex-1 items-center gap-2.5 px-2.5 py-2 text-left text-[12.5px]"
                >
                  <SquareTerminal className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                  <span className="flex min-w-0 flex-1 items-center gap-1.5">
                    <span className="type-tag shrink-0 text-foreground">
                      SQL #{entry.sqlNumber}
                    </span>
                    <span className="type-telemetry truncate text-[11px] text-muted-foreground">{entry.preview}</span>
                  </span>
                  {entry.status === "error" ? (
                    <AlertTriangle
                      className="size-3.5 shrink-0 text-destructive-foreground"
                      aria-label="Query failed"
                    />
                  ) : entry.uncertain ? (
                    <AlertTriangle
                      className="size-3.5 shrink-0 text-warning-foreground"
                      aria-label="Partial coverage"
                    />
                  ) : null}
                </button>
                {entry.query && (
                  <Button
                    type="button"
                    size="icon-xs"
                    variant="ghost"
                    aria-label={`Open SQL #${entry.sqlNumber}`}
                    title="Open in SQL"
                    onClick={() => onOpenSql(entry.query)}
                    className="mr-1.5 shrink-0 text-muted-foreground hover:text-foreground"
                  >
                    <ArrowUpRight />
                  </Button>
                )}
              </li>
            ))}
          </ul>

          {hiddenSqlCount > 0 && (
            <button
              type="button"
              aria-expanded={sqlExpanded}
              onClick={onToggleSqlExpanded}
              className="type-telemetry mt-1 flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent/70 hover:text-foreground"
            >
              <span>{sqlExpanded ? "Show fewer" : `${count(hiddenSqlCount, "more SQL query", "more SQL queries")}`}</span>
              <ChevronDown
                className={`size-3.5 transition-transform ${sqlExpanded ? "rotate-180" : ""}`}
                aria-hidden="true"
              />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

export function OutputsIsland({
  outputs,
  scope,
  onJumpTo,
  onOpenSql,
  onOpenCrawls,
  onToggleCrawlWatch,
}: OutputsIslandProps) {
  const [compactOpen, setCompactOpen] = useState(false);
  const [sqlExpanded, setSqlExpanded] = useState(false);
  const compactRef = useRef<HTMLDivElement | null>(null);

  const totalCount = outputs.crawls.length + outputs.visuals.length + outputs.sqls.length;
  const watchingCount = outputs.crawls.filter(
    (entry) => entry.state === "accepted" && entry.watch === "watching",
  ).length;

  useEffect(() => {
    if (!compactOpen) return;
    function onPointerDown(event: MouseEvent) {
      if (compactRef.current && !compactRef.current.contains(event.target as Node)) {
        setCompactOpen(false);
      }
    }
    function onKeyDown(event: KeyboardEvent) {
      if (
        event.key === "Escape" &&
        !document.querySelector("[data-locked-page]") &&
        !compactRef.current?.closest('[hidden], [inert], [aria-hidden="true"]')
      ) {
        setCompactOpen(false);
      }
    }
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [compactOpen]);

  if (totalCount === 0) return null;

  const summaryParts: string[] = [];
  if (outputs.crawls.length > 0) {
    summaryParts.push(count(outputs.crawls.length, "crawl"));
  }
  if (outputs.visuals.length > 0) {
    summaryParts.push(count(outputs.visuals.length, "visual"));
  }
  if (outputs.sqls.length > 0) {
    summaryParts.push(`${outputs.sqls.length} SQL`);
  }
  const summaryDetail = summaryParts.join(" · ");

  return (
    <div className="pointer-events-auto relative">
      <aside
        aria-label="Outputs"
        data-outputs-island="true"
        className="hidden w-72 flex-col overflow-hidden rounded-2xl border bg-card/95 text-card-foreground backdrop-blur-xs lg:flex"
      >
        <OutputsSections
          outputs={outputs}
          scope={scope}
          sqlExpanded={sqlExpanded}
          onToggleSqlExpanded={() => setSqlExpanded((current) => !current)}
          onJumpTo={onJumpTo}
          onOpenSql={onOpenSql}
          onOpenCrawls={onOpenCrawls}
          onToggleCrawlWatch={onToggleCrawlWatch}
        />
      </aside>

      <div ref={compactRef} className="relative lg:hidden">
        <Button
          type="button"
          size="xs"
          variant="outline"
          aria-expanded={compactOpen}
          aria-haspopup="dialog"
          aria-label={`Outputs: ${summaryDetail}`}
          onClick={() => setCompactOpen((current) => !current)}
          className="h-7 rounded-full border-border bg-popover/95 px-2.5 text-xs shadow-sm backdrop-blur-xs"
        >
          <Layers className="size-3.5 text-muted-foreground" aria-hidden="true" />
          <span>Outputs</span>
          <span className="type-telemetry rounded-full bg-accent px-1.5 py-0 text-[10.5px] font-medium text-muted-foreground">
            {totalCount}
          </span>
          {watchingCount > 0 && (
            <Eye
              className="size-3.5 text-info-foreground"
              aria-label={`Watching ${count(watchingCount, "crawl")}`}
            />
          )}
          <ChevronDown
            className={`size-3.5 text-muted-foreground transition-transform ${compactOpen ? "rotate-180" : ""}`}
            aria-hidden="true"
          />
        </Button>

        {compactOpen && (
          <div
            role="dialog"
            aria-label="Outputs"
            className="absolute top-9 right-0 z-30 flex w-72 flex-col overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-lg"
          >
            <OutputsSections
              outputs={outputs}
              scope={scope}
              sqlExpanded={sqlExpanded}
              onToggleSqlExpanded={() => setSqlExpanded((current) => !current)}
              onJumpTo={(itemId) => {
                onJumpTo(itemId);
                setCompactOpen(false);
              }}
              onOpenSql={(sql) => {
                onOpenSql(sql);
                setCompactOpen(false);
              }}
              onOpenCrawls={() => {
                onOpenCrawls();
                setCompactOpen(false);
              }}
              onToggleCrawlWatch={onToggleCrawlWatch}
            />
          </div>
        )}
      </div>
    </div>
  );
}
