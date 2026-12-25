import { useQueries } from "@tanstack/react-query";
import { ArrowUpRight, CheckCircle2, ChevronDown, Eye, EyeOff, Workflow } from "lucide-react";
import { type ReactNode, useState } from "react";
import { LoadingTiles } from "@/components/loading-progress";
import type { Tone } from "@/components/state-dot";
import { CrawlTileMeter } from "@/components/tile-meters";
import { Button } from "@/components/ui/button";
import { crawlStatusQueryKey, isCrawlActiveStatus, resumeTitle } from "@/features/agent/crawl-watch";
import type { AgentCrawlStatusItem, RequestedCrawl } from "@/features/agent/state";
import { crawlCounts, crawlLabel } from "@/features/crawls/history";
import { control, type CrawlStatus, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

const VISIBLE_LINES = 5;

const toneClass: Record<Tone, string> = {
  success: "bg-success",
  warning: "bg-warning",
  info: "bg-info",
  error: "bg-destructive",
  idle: "bg-muted-foreground/50",
};

function address(pattern: string) {
  const text = pattern.replace(/^https:\/\//i, "");
  const slash = text.indexOf("/", text.startsWith("http://") ? "http://".length : 0);
  return slash === -1 ? { host: text, path: "" } : { host: text.slice(0, slash), path: text.slice(slash) };
}

export function crawlsOnHosts(crawls: readonly { pattern: string }[]): string {
  const hosts = new Set(
    crawls.map(({ pattern }) => address(pattern).host.replace(/^http:\/\//i, "").replace(/^\*\./, "").toLowerCase()),
  );
  return `on ${count(hosts.size, "host")}`;
}

export function requestedPages(crawls: readonly RequestedCrawl[]): string {
  const pages = crawls.reduce((total, crawl) => total + (crawl.limit ?? 0), 0);
  return `Up to ${count(pages, "page")} ${crawlsOnHosts(crawls)}`;
}

function Lines({ children }: { children: ReactNode[] }) {
  const [expanded, setExpanded] = useState(false);
  const hidden = children.length - VISIBLE_LINES;
  return (
    <ul className="mt-3 divide-y divide-border/60 rounded-lg border border-border/60 bg-panel px-3.5">
      {expanded ? children : children.slice(0, VISIBLE_LINES)}
      {hidden > 0 && (
        <li>
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded((current) => !current)}
            className="type-telemetry block w-full py-2 text-left text-[11px] text-muted-foreground transition-colors hover:text-foreground"
          >
            {expanded ? "Show fewer" : `See ${formatNumber(hidden)} more`}
          </button>
        </li>
      )}
    </ul>
  );
}

function Line({ crawl, message, children }: { crawl: Pick<RequestedCrawl, "pattern" | "from">; message?: string | null; children: ReactNode }) {
  const { host, path } = address(crawl.pattern);
  return (
    <li className="flex items-baseline gap-4 py-2">
      <span className="min-w-0 flex-1 space-y-0.5 wrap-anywhere select-text">
        <span className="type-telemetry block text-[11.5px] leading-relaxed text-muted-foreground">
          <span className="text-foreground">{host}</span>
          {path}
        </span>
        {crawl.from && (
          <span className="type-telemetry block text-[11px] text-muted-foreground">Starts at {crawl.from}</span>
        )}
        {message && <span className="block text-[11px] text-destructive-foreground">{message}</span>}
      </span>
      {children}
    </li>
  );
}

export function RequestedCrawls({ crawls }: { crawls: readonly RequestedCrawl[] }) {
  return (
    <Lines>
      {crawls.map((crawl, index) => (
        <Line key={index} crawl={crawl}>
          <span className="type-telemetry shrink-0 text-[11.5px] text-foreground">
            {crawl.limit === null ? "No limit" : count(crawl.limit, "page")}
          </span>
        </Line>
      ))}
    </Lines>
  );
}

type Progress = {
  running: boolean;
  collected: number;
  ready: number;
  places: number;
  tone: Tone;
  label: string;
};

function progressOf(
  item: Pick<AgentCrawlStatusItem, "state" | "limit" | "captured">,
  data: CrawlStatus | "statusLost" | null | undefined,
): Progress {
  const live = data === "statusLost" ? null : data;
  const collected = live?.captures ?? item.captured ?? 0;
  const ready = live?.ready_captures ?? item.captured ?? 0;
  const places = live?.places ?? collected;
  const progress = (tone: Tone, label: string, running = false) => ({ running, collected, ready, places, tone, label });
  if (item.state === "failed") return progress("error", "Could not start");
  if (item.state === "gone" || live?.state === "gone") return progress("error", "Gone");
  if (item.state === "statusLost" || data === "statusLost") return progress("error", "Status lost");
  const single = item.limit === 1;
  if (item.state !== "finished" && (live === undefined || (live && isCrawlActiveStatus(live)))) {
    if (live?.state === "waiting") return progress("warning", crawlLabel(live), true);
    if (live && live.state !== "collecting") return progress("info", "Indexing", true);
    const pages = live && !single && item.limit !== null
      ? ` ${formatNumber(places)} / ${formatNumber(item.limit)}`
      : "";
    return progress("info", `Collecting${pages}`, true);
  }
  if (!live && (item.captured === null || item.captured === undefined)) return progress("success", "Finished");
  if (collected === 0) return progress("warning", "Nothing collected");
  if (ready < collected) {
    return progress("warning", `${formatNumber(ready)} of ${formatNumber(collected)} ready to query`);
  }
  return progress("success", single ? "Ready to query" : `${formatNumber(ready)} ready to query`);
}

export function useCrawlRequestProgress(
  scope: Scope,
  crawls: readonly Pick<AgentCrawlStatusItem, "crawlKey" | "state" | "limit" | "captured">[],
) {
  const results = useQueries({
    queries: crawls.map((crawl) => ({
      queryKey: crawlStatusQueryKey(scope, crawl.crawlKey ?? ""),
      queryFn: () => control.crawlStatus(scope, crawl.crawlKey!),
      enabled: false,
    })),
  });
  const each = crawls.map((crawl, index) => progressOf(crawl, crawl.crawlKey ? results[index].data : undefined));
  const total = (field: "collected" | "ready" | "places") => each.reduce((sum, progress) => sum + progress[field], 0);
  const statuses = results.map(({ data }) => (data && data !== "statusLost" ? data : null));
  const stale = results.some((result) => result.isError);
  const collected = total("collected");
  const ready = total("ready");
  return {
    each,
    running: each.some((progress) => progress.running),
    ended: each.filter((progress) => !progress.running).length,
    failed: crawls.filter((crawl) => crawl.state === "failed").length,
    collected,
    ready,
    places: total("places"),
    limit: crawls.reduce((sum, crawl) => sum + (crawl.limit ?? 0), 0),
    counts: crawlCounts(
      {
        captures: collected,
        ready_captures: ready,
        last_known: statuses.some((status) => status?.last_known),
        ready_last_known: statuses.some((status) => status?.ready_last_known),
      },
      stale,
    ),
  };
}

export type CrawlRequestProgress = ReturnType<typeof useCrawlRequestProgress>;

export function CrawlRequestMeter({ progress, size }: { progress: CrawlRequestProgress; size: "sm" | "md" }) {
  return (
    <CrawlTileMeter
      indexed={progress.ready}
      awaiting={progress.collected - progress.ready}
      captured={progress.collected}
      places={progress.places}
      limit={progress.limit}
      active={progress.running}
      tiles={size === "sm" ? 16 : 50}
      size={size}
      className={size === "sm" ? "flex" : undefined}
    />
  );
}

export function StatusTile({ tone }: { tone: Tone }) {
  return <span aria-hidden="true" className={`inline-block size-1.5 shrink-0 rounded-[1.5px] ${toneClass[tone]}`} />;
}

export function crawlRequestTone(progress: CrawlRequestProgress): Tone {
  if (progress.running) return "info";
  return progress.each.every((crawl) => crawl.tone === "error") ? "error" : "success";
}

export function couldNotStart(progress: CrawlRequestProgress): string {
  return progress.failed > 0 ? ` · ${formatNumber(progress.failed)} could not start` : "";
}

export function CrawlRequestCard({
  crawls,
  approved,
  scope,
  onOpenCrawls,
  onToggleWatch,
}: {
  crawls: readonly AgentCrawlStatusItem[];
  approved: boolean;
  scope: Scope;
  onOpenCrawls: () => void;
  onToggleWatch: (itemIds: string[]) => void;
}) {
  const progress = useCrawlRequestProgress(scope, crawls);
  const watch = requestWatch(crawls);
  const lines = crawls
    .map((crawl, index) => ({ crawl, progress: progress.each[index] }))
    .sort((a, b) => Number(b.progress.tone === "error") - Number(a.progress.tone === "error"));

  return (
    <section id={crawls[0].id} aria-label={count(crawls.length, "crawl")} className="rounded-2xl border bg-card p-4 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {progress.running ? (
            <LoadingTiles />
          ) : (
            <Workflow className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          <span className="type-telemetry text-[12px] font-medium text-foreground">{count(crawls.length, "crawl")}</span>
          {approved && (
            <span className="type-tag text-success-foreground">
              <CheckCircle2 className="size-3" aria-hidden="true" />
              Approved
            </span>
          )}
          <span className="type-tag text-muted-foreground">
            <StatusTile tone={crawlRequestTone(progress)} />
            {progress.running ? `${progress.ended} of ${crawls.length} ended` : "Ended"}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {watch && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              aria-pressed={watch.watching}
              title={resumeTitle(watch.watching)}
              onClick={() => onToggleWatch(watch.itemIds)}
              className={watch.watching ? "text-info-foreground" : "text-muted-foreground hover:text-foreground"}
            >
              {watch.watching ? <Eye /> : <EyeOff />}
              Resume when all are done
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={onOpenCrawls}
            className="text-muted-foreground hover:text-foreground"
          >
            View in Crawls
            <ArrowUpRight />
          </Button>
        </div>
      </div>

      <div className="mt-3">
        <CrawlRequestMeter progress={progress} size="md" />
      </div>
      <p className="type-telemetry mt-2.5 text-[11px] text-muted-foreground">
        {progress.counts}
        {couldNotStart(progress)}
      </p>

      <Lines>
        {lines.map(({ crawl, progress: line }) => (
          <Line key={crawl.id} crawl={crawl} message={["failed", "gone", "statusLost"].includes(crawl.state) ? crawl.message : null}>
            <span
              className={`type-telemetry inline-flex shrink-0 items-center gap-1.5 text-[11px] ${
                line.tone === "error" ? "text-destructive-foreground" : "text-muted-foreground"
              }`}
            >
              <StatusTile tone={line.tone} />
              {line.label}
            </span>
          </Line>
        ))}
      </Lines>
    </section>
  );
}

export function requestWatch(
  crawls: readonly (Pick<AgentCrawlStatusItem, "crawlKey" | "state" | "watch"> & ({ id: string } | { itemId: string }))[],
): { watching: boolean; itemIds: string[] } | null {
  const running = crawls.filter(
    (crawl) => crawl.state === "accepted" && crawl.crawlKey && crawl.watch !== "none",
  );
  if (running.length === 0) return null;
  const watching = running.some((crawl) => crawl.watch === "watching");
  return {
    watching,
    itemIds: running
      .filter((crawl) => (crawl.watch === "watching") === watching)
      .map((crawl) => ("itemId" in crawl ? crawl.itemId : crawl.id)),
  };
}

export function CrawlRequestRow({
  crawls,
  scope,
  onJumpTo,
  onToggleWatch,
  children,
}: {
  crawls: readonly (Pick<AgentCrawlStatusItem, "crawlKey" | "state" | "limit" | "captured" | "watch" | "pattern"> & { itemId: string })[];
  scope: Scope;
  onJumpTo: () => void;
  onToggleWatch: (itemIds: string[]) => void;
  children: ReactNode;
}) {
  const [expanded, setExpanded] = useState(false);
  const progress = useCrawlRequestProgress(scope, crawls);
  const watch = requestWatch(crawls);
  const label = `${count(crawls.length, "crawl")} ${crawlsOnHosts(crawls)}`;
  return (
    <li>
      <div className="flex items-center gap-1 rounded-lg transition-colors hover:bg-accent/70">
        <button
          type="button"
          onClick={onJumpTo}
          className="flex min-w-0 flex-1 items-start gap-3 px-2.5 py-2 text-left text-[13px]"
        >
          {progress.running ? (
            <LoadingTiles className="mt-1" />
          ) : (
            <Workflow className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          <span className="min-w-0 flex-1 space-y-1">
            <span className="type-telemetry block truncate text-[11.5px] font-medium text-foreground">{label}</span>
            <CrawlRequestMeter progress={progress} size="sm" />
            <span className="type-telemetry flex items-center gap-1.5 text-[10.5px] text-muted-foreground">
              <StatusTile tone={crawlRequestTone(progress)} />
              <span className="wrap-anywhere">
                {progress.running
                  ? `${progress.ended} of ${crawls.length} ended`
                  : `${formatNumber(progress.ready)} ready${couldNotStart(progress)}`}
              </span>
            </span>
          </span>
        </button>
        <div className="mr-1.5 flex shrink-0 items-center gap-1">
          {watch && (
            <Button
              type="button"
              size="icon-xs"
              variant="ghost"
              aria-pressed={watch.watching}
              aria-label={`Resume when all are done for ${label}`}
              title={resumeTitle(watch.watching)}
              onClick={() => onToggleWatch(watch.itemIds)}
              className={
                watch.watching
                  ? "text-info-foreground hover:bg-info/15 hover:text-info-foreground"
                  : "text-muted-foreground/60 hover:text-foreground"
              }
            >
              {watch.watching ? <Eye /> : <EyeOff />}
            </Button>
          )}
          <Button
            type="button"
            size="icon-xs"
            variant="ghost"
            aria-expanded={expanded}
            aria-label={`${expanded ? "Hide" : "Show"} ${label}`}
            onClick={() => setExpanded((current) => !current)}
            className="text-muted-foreground hover:text-foreground"
          >
            <ChevronDown className={`transition-transform ${expanded ? "rotate-180" : ""}`} />
          </Button>
        </div>
      </div>
      {expanded && <ul className="ml-3 space-y-1 border-l pl-1">{children}</ul>}
    </li>
  );
}
