import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowUpRight, CheckCircle2, ShieldAlert, Workflow, XCircle } from "lucide-react";
import { LoadingTiles } from "@/components/loading-progress";
import { StateDot, type Tone } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { CRAWL_POLL_INTERVAL_MS, crawlStatusQueryKey, isCrawlActiveStatus } from "@/features/agent/crawl-watch";
import type { AgentCrawlApprovalItem, AgentCrawlStatusItem } from "@/features/agent/state";
import { control, type CrawlStatus, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

export function CrawlApprovalCard({
  item,
  onDecision,
}: {
  item: AgentCrawlApprovalItem;
  onDecision: (allow: boolean) => void;
}) {
  const isCrawl = item.toolName === "mcp__owc__crawl" || item.toolName === "crawl";
  const busy = item.decision === "approving" || item.decision === "declining";

  return (
    <section
      id={item.id}
      aria-label={isCrawl ? "Crawl approval" : `Permission request for ${item.toolName}`}
      className="rounded-2xl border bg-card p-4 text-xs"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex items-center gap-2">
          <ShieldAlert className="size-4 shrink-0 text-warning-foreground" aria-hidden="true" />
          <h3 className="text-[13px] font-medium text-foreground">
            {isCrawl ? "Approve crawl request" : `Approve tool: ${item.toolName}`}
          </h3>
        </div>
        {item.decision === "approved" && (
          <span className="inline-flex items-center gap-1 text-[11px] font-medium text-success-foreground">
            <CheckCircle2 className="size-3.5" aria-hidden="true" />
            Approved
          </span>
        )}
        {item.decision === "declined" && (
          <span className="inline-flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
            <XCircle className="size-3.5" aria-hidden="true" />
            Declined
          </span>
        )}
      </div>

      {(item.from || item.pattern || item.limit !== null) && (
        <dl className="mt-2.5 grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 rounded-lg bg-muted px-3 py-2">
          {item.from && (
            <div className="contents">
              <dt className="text-muted-foreground">Start</dt>
              <dd className="min-w-0 font-mono text-foreground wrap-anywhere select-text">{item.from}</dd>
            </div>
          )}
          {item.pattern && (
            <div className="contents">
              <dt className="text-muted-foreground">Pattern</dt>
              <dd className="min-w-0 font-mono text-foreground wrap-anywhere select-text">{item.pattern}</dd>
            </div>
          )}
          {item.limit !== null && (
            <div className="contents">
              <dt className="text-muted-foreground">Limit</dt>
              <dd className="font-mono text-foreground tabular-nums">{count(item.limit, "page")}</dd>
            </div>
          )}
        </dl>
      )}

      <p className="mt-2 text-[11px] text-muted-foreground">
        Only crawl public pages you have permission to collect. OWC does not check robots.txt.
      </p>

      {item.error && (
        <p role="alert" className="mt-2 text-destructive-foreground">
          {item.error}
        </p>
      )}

      {item.decision === "pending" && (
        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => onDecision(false)}
            className="text-muted-foreground hover:text-foreground"
          >
            Decline
          </Button>
          <Button type="button" size="xs" onClick={() => onDecision(true)}>
            Approve &amp; start
          </Button>
        </div>
      )}

      {busy && (
        <p role="status" className="mt-3 flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          <span>{item.decision === "approving" ? "Approving crawl…" : "Declining crawl…"}</span>
        </p>
      )}
    </section>
  );
}

function liveCrawlState(status: CrawlStatus): { tone: Tone; label: string } {
  if (status.state === "StillCollecting" || status.state === "Unknown") {
    return { tone: "info", label: "Collecting" };
  }
  if (status.awaiting_indexing > 0) {
    return { tone: "info", label: "Indexing" };
  }
  if (status.state === "LimitReached") {
    return { tone: "success", label: "Limit reached" };
  }
  return { tone: "success", label: "Finished" };
}

export function CrawlStatusCard({
  item,
  scope,
  onOpenCrawls,
}: {
  item: AgentCrawlStatusItem;
  scope: Scope;
  onOpenCrawls: () => void;
}) {
  const shouldPoll = Boolean(item.crawlKey && item.state === "accepted");
  const statusQuery = useQuery({
    queryKey: crawlStatusQueryKey(scope, item.crawlKey ?? ""),
    queryFn: () => control.crawlStatus(scope, item.crawlKey!),
    enabled: shouldPoll,
    networkMode: "always",
    retry: false,
    refetchInterval: (query) => {
      const data = query.state.data;
      if (!data) return CRAWL_POLL_INTERVAL_MS;
      return isCrawlActiveStatus(data) ? CRAWL_POLL_INTERVAL_MS : false;
    },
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

  const live = statusQuery.data;
  const liveBadge = live ? liveCrawlState(live) : null;
  const isActive =
    item.state === "accepted" && (live !== undefined ? isCrawlActiveStatus(live) : true);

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
          <span className="font-medium text-foreground">Crawl</span>
          <span className="truncate font-mono text-[11.5px] text-muted-foreground">
            {item.crawlKey ?? item.pattern}
          </span>
          {liveBadge ? (
            <span className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <StateDot tone={liveBadge.tone} />
              <span>{liveBadge.label}</span>
            </span>
          ) : item.state === "finished" ? (
            <span className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <StateDot tone="success" />
              <span>Finished</span>
            </span>
          ) : (
            <span className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <StateDot tone="info" />
              <span>Accepted</span>
            </span>
          )}
        </div>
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

      {live ? (
        <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground tabular-nums">
          <span>{count(live.captures, "captured page")}</span>
          <span>{formatNumber(live.ready_captures)} indexed</span>
          <span>{formatNumber(live.awaiting_indexing)} awaiting indexing</span>
          {live.partial && (
            <span className="inline-flex items-center gap-1 text-warning-foreground">
              <AlertTriangle className="size-3" aria-hidden="true" />
              Partial holder answers
            </span>
          )}
        </div>
      ) : item.state === "finished" ? (
        <p className="mt-2 text-[11px] text-muted-foreground">
          {item.captured !== null && item.captured !== undefined
            ? `${count(item.captured, "page")} captured${item.capped ? " (limit reached)" : ""}.`
            : item.message ?? "Crawl finished."}
        </p>
      ) : (
        <p className="mt-2 text-[11px] text-muted-foreground">
          {statusQuery.isError
            ? "Crawl accepted; live progress is unavailable right now."
            : item.message ?? "Crawl accepted and collecting in the background."}
        </p>
      )}
    </section>
  );
}
