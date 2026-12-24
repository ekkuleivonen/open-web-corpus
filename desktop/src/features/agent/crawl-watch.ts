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

export function formatCrawlWakeupPrompt(
  crawlKey: string,
  status: CrawlStatus,
  stalledIndexing: boolean,
): string {
  const outcome = status.state === "LimitReached" ? "reached its page limit" : "finished";
  const parts: string[] = [
    `Crawl ${crawlKey} ${outcome}: ${count(status.captures - status.redirects - status.flagged, "captured page")}, ${formatNumber(status.ready_captures)} indexed, ${formatNumber(status.awaiting_indexing)} awaiting indexing.`,
  ];
  if (status.redirects + status.flagged > 0) {
    parts.push(`It also saved ${count(status.redirects, "redirect")} and ${count(status.flagged, "flagged capture")}.`);
  }
  if (status.moved) {
    parts.push(`The starting page has moved to ${status.moved}, outside the pattern. Start a crawl there for more.`);
  }
  if (status.lost) {
    parts.push("The redirects from the starting page do not lead to a page.");
  }
  if (stalledIndexing && status.awaiting_indexing > 0) {
    parts.push("Indexing has not progressed recently; continue with the ready captures and note what is still awaiting indexing.");
  } else {
    parts.push("Continue with the user's request using the newly indexed pages.");
  }
  if (status.partial) {
    parts.push("Some holder replies were partial.");
  }
  return parts.join(" ");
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
