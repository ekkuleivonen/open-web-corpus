import type { CrawlWakeupPromptContext } from "@/features/agent/bridge";
import type { CrawlStatus, Scope } from "@/lib/control";
import { crawlCounts } from "@/features/crawls/history";
export { following as isCrawlActiveStatus } from "@/features/crawls/history";

export const CRAWL_POLL_INTERVAL_MS = 2000;

export type CrawlWatchOptions = {
  pollMs?: number;
};

export function crawlStatusQueryKey(scope: Scope, crawlKey: string) {
  return ["agent-crawl-status", scope.generation, scope.networkId, crawlKey] as const;
}

export function buildCrawlWakeupContext(
  crawlKey: string,
  status: CrawlStatus,
): CrawlWakeupPromptContext {
  return {
    kind: "crawlWakeup",
    crawlKey,
    outcome: status.state === "limit_reached" ? "limitReached" : "finished",
    captures: status.captures,
    redirects: status.redirects,
    flagged: status.flagged,
    readyCaptures: status.ready_captures,
    moved: status.moved ?? null,
    lost: Boolean(status.lost),
  };
}

export function formatCrawlWakeupSummary(
  crawlKey: string,
  status: CrawlStatus,
): string {
  const outcome = status.state === "limit_reached" ? "limit reached" : "finished";
  return `Crawl ${crawlKey} ${outcome} · ${crawlCounts(status)}`;
}
