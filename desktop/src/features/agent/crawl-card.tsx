import { useQuery } from "@tanstack/react-query";
import { ArrowUpRight, CheckCircle2, Eye, EyeOff, ShieldAlert, Workflow, XCircle } from "lucide-react";
import { LoadingTiles } from "@/components/loading-progress";
import type { Tone } from "@/components/state-dot";
import { CrawlTileMeter } from "@/components/tile-meters";
import { Button } from "@/components/ui/button";
import { RequestedCrawls, requestedPages } from "@/features/agent/crawl-request";
import { crawlStatusQueryKey, isCrawlActiveStatus, resumeTitle } from "@/features/agent/crawl-watch";
import type { AgentCrawlApprovalItem, AgentCrawlStatusItem } from "@/features/agent/state";
import { crawlCounts, crawlLabel } from "@/features/crawls/history";
import { control, type CrawlStatus, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

function describeCrawlScope(pattern: string | null, limit: number | null): string | null {
  if (!pattern) return null;
  const cleaned = pattern.replace(/^https?:\/\//i, "");
  const slash = cleaned.indexOf("/");
  const host = slash === -1 ? cleaned : cleaned.slice(0, slash);
  const path = slash === -1 ? "" : cleaned.slice(slash);
  const sub = host.startsWith("*.");
  const bareHost = sub ? host.slice(2) : host;
  const scope = sub
    ? `Links on ${bareHost} and subdomains`
    : path === "/*" || path === "" || path === "/"
      ? `Links on ${bareHost}`
      : path.includes("*")
        ? `Links under ${bareHost}${path.replace(/\*+$/, "")}`
        : `Single page ${bareHost}${path}`;
  return limit !== null ? `${scope} · up to ${count(limit, "page")}` : scope;
}

export function CrawlApprovalCard({
  item,
  onDecision,
  onQuickReply,
}: {
  item: AgentCrawlApprovalItem;
  onDecision: (allow: boolean) => void;
  onQuickReply?: (draft: string) => void;
}) {
  const isCrawl = item.toolName === "mcp__owc__crawl" || item.toolName === "crawl";
  const busy = item.decision === "approving" || item.decision === "declining";
  const many = item.crawls.length > 1;
  const crawl = item.crawls.length === 1 ? item.crawls[0] : null;
  const scopeSummary = many ? requestedPages(item.crawls) : isCrawl && crawl ? describeCrawlScope(crawl.pattern, crawl.limit) : null;
  const unreadable = isCrawl && (item.crawls.length === 0 || item.crawls.some(({ pattern }) => !pattern));

  return (
    <section
      id={item.id}
      aria-label={isCrawl ? "Crawl approval" : `Permission request for ${item.toolName}`}
      className="rounded-2xl border bg-card p-4 text-xs"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex items-center gap-2">
          <ShieldAlert className="size-4 shrink-0 text-warning-foreground" aria-hidden="true" />
          <h3 className="text-[13.5px] font-semibold tracking-[-0.01em] text-foreground">
            {many ? `Approve ${count(item.crawls.length, "crawl")}` : isCrawl ? "Approve crawl request" : `Approve tool: ${item.toolName}`}
          </h3>
        </div>
        {item.decision === "approved" && (
          <span className="type-tag text-success-foreground uppercase tracking-[0.06em]">
            <CheckCircle2 className="size-3" aria-hidden="true" />
            Approved
          </span>
        )}
        {item.decision === "declined" && (
          <span className="type-tag text-muted-foreground uppercase tracking-[0.06em]">
            <XCircle className="size-3" aria-hidden="true" />
            Declined
          </span>
        )}
        {item.decision === "expired" && (
          <span className="type-tag text-muted-foreground uppercase tracking-[0.06em]">
            Expired
          </span>
        )}
      </div>

      {scopeSummary && (
        <p className="mt-2 text-xs font-medium text-foreground">{scopeSummary}</p>
      )}

      {many && <RequestedCrawls crawls={item.crawls} />}

      {crawl && (
        <dl className="mt-3 grid grid-cols-[max-content_1fr] items-baseline gap-x-4 gap-y-1.5 rounded-lg border border-border/60 bg-panel px-3.5 py-2.5">
          {crawl.from && (
            <div className="contents">
              <dt className="type-label">Start</dt>
              <dd className="type-telemetry min-w-0 text-[11.5px] text-foreground wrap-anywhere select-text">{crawl.from}</dd>
            </div>
          )}
          {crawl.pattern && (
            <div className="contents">
              <dt className="type-label">Pattern</dt>
              <dd className="type-telemetry min-w-0 text-[11.5px] text-foreground wrap-anywhere select-text">{crawl.pattern}</dd>
            </div>
          )}
          {crawl.limit !== null && (
            <div className="contents">
              <dt className="type-label">Limit</dt>
              <dd className="type-telemetry text-[11.5px] text-foreground">{count(crawl.limit, "page")}</dd>
            </div>
          )}
        </dl>
      )}

      {unreadable && (
        <p role="alert" className="mt-2 text-destructive-foreground">
          The AI harness did not say what to crawl.
        </p>
      )}

      {item.error && (
        <p role="alert" className="mt-2 text-destructive-foreground">
          {item.error}
        </p>
      )}

      {item.decision === "pending" && (
        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          {isCrawl && crawl && onQuickReply && (crawl.limit === null || crawl.limit > 25) && (
            <Button
              type="button"
              size="xs"
              variant="outline"
              onClick={() => onQuickReply(`Please crawl ${crawl.pattern} with a limit of 25 pages instead.`)}
              className="mr-auto text-muted-foreground hover:text-foreground"
            >
              Ask for 25 pages instead
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => onDecision(false)}
            className="text-muted-foreground hover:text-foreground"
          >
            {many ? "Decline all" : "Decline"}
          </Button>
          {!unreadable && (
            <Button type="button" size="xs" onClick={() => onDecision(true)}>
              {many ? `Approve & start ${count(item.crawls.length, "crawl")}` : "Approve & start"}
            </Button>
          )}
        </div>
      )}

      {busy && (
        <p role="status" className="mt-3 flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          <span>{`${item.decision === "approving" ? "Approving" : "Declining"} ${many ? "crawls" : "crawl"}…`}</span>
        </p>
      )}
    </section>
  );
}

function liveCrawlState(status: CrawlStatus): { tone: Tone; label: string } {
  const tone = status.state === "waiting" || status.state === "gone" ? "warning" : status.state === "collecting" ? "info" : "success";
  return { tone, label: crawlLabel(status) };
}

const statusTileTone: Record<Tone, string> = {
  success: "bg-success",
  warning: "bg-warning",
  info: "bg-info",
  error: "bg-destructive",
  idle: "bg-muted-foreground/50",
};

function StatusTile({ tone }: { tone: Tone }) {
  return <span aria-hidden="true" className={`inline-block size-1.5 shrink-0 rounded-[1.5px] ${statusTileTone[tone]}`} />;
}

export function CrawlStatusCard({
  item,
  scope,
  onOpenCrawls,
  onToggleWatch,
}: {
  item: AgentCrawlStatusItem;
  scope: Scope;
  onOpenCrawls: () => void;
  onToggleWatch?: () => void;
}) {
  const statusQuery = useQuery({
    queryKey: crawlStatusQueryKey(scope, item.crawlKey ?? ""),
    queryFn: () => control.crawlStatus(scope, item.crawlKey!),
    enabled: false,
  });

  if (item.state === "failed") {
    return (
      <section
        id={item.id}
        role="alert"
        aria-label="Crawl failed"
        className="rounded-xl border border-destructive/35 bg-card p-3.5 text-xs"
      >
        <div className="flex items-center justify-between gap-2">
          <span className="font-medium text-destructive-foreground">Crawl could not start</span>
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
        {item.message && (
          <p className="mt-1.5 font-mono text-[11px] text-muted-foreground wrap-anywhere select-text">
            {item.message}
          </p>
        )}
      </section>
    );
  }

  const live = statusQuery.data === "statusLost" ? null : statusQuery.data;
  const liveBadge = live ? liveCrawlState(live) : null;
  const isActive =
    item.state === "accepted" && (live === undefined || (live !== null && isCrawlActiveStatus(live)));
  const effectiveLimit = live?.limit ?? item.limit;

  return (
    <section
      id={item.id}
      aria-label={item.crawlKey ? `Crawl ${item.crawlKey}` : "Crawl progress"}
      className="rounded-2xl border bg-card p-4 text-xs"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {isActive ? (
            <LoadingTiles />
          ) : (
            <Workflow className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          <span className="type-label shrink-0">Crawl</span>
          <span className="type-telemetry truncate text-[12px] font-medium text-foreground">
            {item.crawlKey ?? item.pattern}
          </span>
          {liveBadge ? (
            <span className="type-tag text-muted-foreground">
              <StatusTile tone={liveBadge.tone} />
              <span>{liveBadge.label}</span>
            </span>
          ) : item.state === "gone" || item.state === "statusLost" ? (
            <span className="type-tag text-muted-foreground">{item.state === "gone" ? "Gone" : "Status lost"}</span>
          ) : item.state === "finished" ? (
            <span className="type-tag text-muted-foreground">
              <StatusTile tone="success" />
              <span>{item.capped ? "Limit reached" : "Finished"}</span>
            </span>
          ) : (
            <span className="type-tag text-muted-foreground">
              <StatusTile tone="info" />
              <span>Accepted</span>
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {isActive && onToggleWatch && item.crawlKey && item.watch !== "none" && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              aria-pressed={item.watch === "watching"}
              onClick={onToggleWatch}
              title={resumeTitle(item.watch === "watching")}
              className={item.watch === "watching" ? "text-info-foreground" : "text-muted-foreground hover:text-foreground"}
            >
              {item.watch === "watching" ? <Eye /> : <EyeOff />}
              Resume when done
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

      {live ? (
        <div className="mt-3 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <CrawlTileMeter
              indexed={live.ready_captures}
              awaiting={live.captures - live.ready_captures}
              captured={live.captures}
              places={live.places}
              limit={effectiveLimit}
              active={isActive}
              tiles={50}
              size="md"
            />
          </div>
          <p className="type-telemetry text-[11px] text-muted-foreground">{crawlCounts(live, statusQuery.isError)}</p>
        </div>
      ) : item.state === "finished" || item.state === "gone" || item.state === "statusLost" ? (
        <div className="mt-3 space-y-2">
          {item.captured !== null && item.captured !== undefined && (
            <div className="flex flex-wrap items-center justify-between gap-3">
              <CrawlTileMeter
                indexed={item.captured}
                awaiting={0}
                captured={item.captured}
                limit={effectiveLimit}
                active={false}
                tiles={50}
                size="md"
              />
            </div>
          )}
          <p className="type-telemetry text-[11px] text-muted-foreground">
            {item.captured !== null && item.captured !== undefined
              ? `${formatNumber(item.captured)} collected · ${formatNumber(item.captured)} ready to query`
              : item.message ?? "Crawl finished."}
          </p>
        </div>
      ) : (
        <p className="mt-2.5 text-[11px] text-muted-foreground">
          {statusQuery.isError
            ? "Crawl accepted. Live progress is unavailable right now."
            : item.message ?? "Crawl accepted and collecting in the background."}
        </p>
      )}
    </section>
  );
}
