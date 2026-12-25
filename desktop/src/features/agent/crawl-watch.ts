import type { CrawlWakeupPromptContext } from "@/features/agent/bridge";
import type { CrawlStatus, Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

export const CRAWL_POLL_INTERVAL_MS = 2000;
export const INDEXING_STALL_TIMEOUT_MS = 30_000;

export type CrawlWatchOptions = {
  pollMs?: number;
  stallTimeoutMs?: number;
};

export function crawlStatusQueryKey(scope: Scope, crawlKey: string) {
  return ["agent-crawl-status", scope.generation, scope.networkId, crawlKey] as const;
}

export function isCrawlTerminal(status: CrawlStatus): boolean {
  return status.state === "Finished" || status.state === "LimitReached";
}

export function isCrawlActiveStatus(status: CrawlStatus): boolean {
  return !isCrawlTerminal(status) || status.awaiting_indexing > 0;
}

export function buildCrawlWakeupContext(
  crawlKey: string,
  status: CrawlStatus,
  stalledIndexing: boolean,
): CrawlWakeupPromptContext {
  return {
    kind: "crawlWakeup",
    crawlKey,
    outcome: status.state === "LimitReached" ? "limitReached" : "finished",
    captures: status.captures,
    redirects: status.redirects,
    flagged: status.flagged,
    readyCaptures: status.ready_captures,
    awaitingIndexing: status.awaiting_indexing,
    moved: status.moved ?? null,
    lost: Boolean(status.lost),
    stalledIndexing,
    partial: Boolean(status.partial),
  };
}

export function formatCrawlWakeupSummary(
  crawlKey: string,
  status: CrawlStatus,
  stalledIndexing: boolean,
): string {
  const outcome = status.state === "LimitReached" ? "reached limit" : "finished";
  if (stalledIndexing && status.awaiting_indexing > 0) {
    return `Crawl ${crawlKey} ${outcome} · ${formatNumber(status.ready_captures)}/${formatNumber(status.captures)} indexed`;
  }
  return `Crawl ${crawlKey} ${outcome} · ${formatNumber(status.ready_captures)} indexed`;
}

export function formatCrawlWakeupsSummary(wakeups: readonly CrawlWakeupPromptContext[]): string {
  const ready = wakeups.reduce((total, wakeup) => total + wakeup.readyCaptures, 0);
  const awaiting = wakeups.reduce((total, wakeup) => total + wakeup.awaitingIndexing, 0);
  const summary = `${count(wakeups.length, "crawl")} ended · ${formatNumber(ready)} indexed`;
  return awaiting > 0 ? `${summary} · ${formatNumber(awaiting)} awaiting indexing` : summary;
}
