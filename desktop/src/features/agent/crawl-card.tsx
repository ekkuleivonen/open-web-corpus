import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowUpRight, CheckCircle2, Eye, EyeOff, ShieldAlert, Workflow, XCircle } from "lucide-react";
import { LoadingTiles } from "@/components/loading-progress";
import type { Tone } from "@/components/state-dot";
import { CrawlTileMeter, CrawlTileSwatch } from "@/components/tile-meters";
import { Button } from "@/components/ui/button";
import { CRAWL_POLL_INTERVAL_MS, crawlStatusQueryKey, isCrawlActiveStatus } from "@/features/agent/crawl-watch";
import type { AgentCrawlApprovalItem, AgentCrawlStatusItem } from "@/features/agent/state";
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
  const scopeSummary = isCrawl ? describeCrawlScope(item.pattern, item.limit) : null;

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
            {isCrawl ? "Approve crawl request" : `Approve tool: ${item.toolName}`}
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

      {(item.from || item.pattern || item.limit !== null) && (
        <dl className="mt-3 grid grid-cols-[max-content_1fr] items-baseline gap-x-4 gap-y-1.5 rounded-lg border border-border/60 bg-panel px-3.5 py-2.5">
          {item.from && (
            <div className="contents">
              <dt className="type-label">Start</dt>
              <dd className="type-telemetry min-w-0 text-[11.5px] text-foreground wrap-anywhere select-text">{item.from}</dd>
            </div>
          )}
          {item.pattern && (
            <div className="contents">
              <dt className="type-label">Pattern</dt>
              <dd className="type-telemetry min-w-0 text-[11.5px] text-foreground wrap-anywhere select-text">{item.pattern}</dd>
            </div>
          )}
          {item.limit !== null && (
            <div className="contents">
              <dt className="type-label">Limit</dt>
              <dd className="type-telemetry text-[11.5px] text-foreground">{count(item.limit, "page")}</dd>
            </div>
          )}
        </dl>
      )}

      <p className="mt-2.5 text-[11px] leading-relaxed text-muted-foreground">
        Only crawl public pages you have permission to collect. OWC does not check robots.txt.
      </p>

      {item.error && (
        <p role="alert" className="mt-2 text-destructive-foreground">
          {item.error}
        </p>
      )}

      {item.decision === "pending" && (
        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          {isCrawl && onQuickReply && (item.limit === null || item.limit > 25) && (
            <Button
              type="button"
              size="xs"
              variant="outline"
              onClick={() => onQuickReply(`Please crawl ${item.pattern ?? item.from ?? "that site"} with a limit of 25 pages instead.`)}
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
          ) : item.state === "finished" ? (
            <span className="type-tag text-muted-foreground">
              <StatusTile tone="success" />
              <span>Finished</span>
            </span>
          ) : (
            <span className="type-tag text-muted-foreground">
              <StatusTile tone="info" />
              <span>Accepted</span>
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {onToggleWatch && item.crawlKey && (item.watch === "watching" || item.watch === "off") && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              aria-pressed={item.watch === "watching"}
              onClick={onToggleWatch}
              title={item.watch === "watching" ? "Resume when done (click to turn off)" : "Resume when done is off (click to turn on)"}
              className={item.watch === "watching" ? "text-info-foreground" : "text-muted-foreground hover:text-foreground"}
            >
              {item.watch === "watching" ? <Eye /> : <EyeOff />}
              {item.watch === "watching" ? "Resume when done" : "Resume off"}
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
              awaiting={live.awaiting_indexing}
              captured={live.captures}
              places={live.places}
              limit={effectiveLimit}
              active={isActive}
              tiles={50}
              size="md"
            />
            <span className="type-telemetry text-[11px] text-muted-foreground">
              <span className="font-medium text-foreground">{formatNumber(effectiveLimit !== null ? live.places : live.captures)}</span>
              {effectiveLimit !== null ? ` / ${formatNumber(effectiveLimit)}` : " captured"}
            </span>
          </div>
          <div className="type-telemetry flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-muted-foreground">
            <span className="inline-flex items-center gap-1.5">
              <CrawlTileSwatch kind="indexed" />
              <span>
                <span className="text-foreground/90">{formatNumber(live.ready_captures)}</span> indexed
              </span>
            </span>
            <span className="inline-flex items-center gap-1.5">
              <CrawlTileSwatch kind="awaiting" pulsing={live.awaiting_indexing > 0} />
              <span>
                <span className={live.awaiting_indexing > 0 ? "text-foreground/90" : undefined}>
                  {formatNumber(live.awaiting_indexing)}
                </span>{" "}
                awaiting indexing
              </span>
            </span>
            {effectiveLimit !== null && (
              <span className="inline-flex items-center gap-1.5">
                <CrawlTileSwatch kind="remaining" />
                <span>{formatNumber(Math.max(0, effectiveLimit - live.places))} remaining</span>
              </span>
            )}
            {live.partial && (
              <span className="inline-flex items-center gap-1 font-sans tracking-normal text-warning-foreground">
                <AlertTriangle className="size-3" aria-hidden="true" />
                Partial holder answers
              </span>
            )}
          </div>
        </div>
      ) : item.state === "finished" ? (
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
              <span className="type-telemetry text-[11px] text-muted-foreground">
                <span className="font-medium text-foreground">{formatNumber(item.captured)}</span>
                {effectiveLimit !== null ? ` / ${formatNumber(effectiveLimit)}` : " captured"}
              </span>
            </div>
          )}
          <p className="type-telemetry text-[11px] text-muted-foreground">
            {item.captured !== null && item.captured !== undefined
              ? `${count(item.captured, "page")} captured${item.capped ? " (limit reached)" : ""}.`
              : item.message ?? "Crawl finished."}
          </p>
        </div>
      ) : (
        <p className="mt-2.5 text-[11px] text-muted-foreground">
          {statusQuery.isError
            ? "Crawl accepted; live progress is unavailable right now."
            : item.message ?? "Crawl accepted and collecting in the background."}
        </p>
      )}
    </section>
  );
}
