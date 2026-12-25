import type { CrawlWakeupPromptContext } from "@/features/agent/bridge";
import type { CrawlStatus, Scope } from "@/lib/control";
import { crawlCounts, following } from "@/features/crawls/history";
import { count } from "@/lib/text";
export { following as isCrawlActiveStatus } from "@/features/crawls/history";

export const INDEXING_STALL_TIMEOUT_MS = 30_000;
export const CRAWL_POLL_INTERVAL_MS = 2000;

export function resumeTitle(watching: boolean) {
  const action = watching ? "Turn off" : "Turn on";
  return `${action} Resume when done. After collection ends, the Agent resumes when all captures are ready to query or indexing stalls for 30 seconds.`;
}

export type CrawlWatchOptions = {
  pollMs?: number;
  stallTimeoutMs?: number;
};

export function crawlStatusQueryKey(scope: Scope, crawlKey: string) {
  return ["agent-crawl-status", scope.generation, scope.networkId, crawlKey] as const;
}

export type CrawlAbsence = "leftList" | "gone" | "statusLost" | undefined;

export function buildCrawlWakeupContext(
  crawlKey: string,
  status: CrawlStatus | undefined,
  absence: CrawlAbsence,
): CrawlWakeupPromptContext {
  if (absence || !status) {
    return {
      kind: "crawlWakeup",
      crawlKey,
      outcome: absence ?? "leftList",
      captures: status?.captures,
      readyCaptures: status?.ready_captures,
      readyLastKnown: true,
      stalledIndexing: false,
    };
  }
  return {
    kind: "crawlWakeup",
    crawlKey,
    outcome: status.state === "limit_reached" ? "limitReached" : "finished",
    captures: status.captures,
    redirects: status.redirects,
    flagged: status.flagged,
    readyCaptures: status.ready_captures,
    readyLastKnown: status.ready_last_known,
    stalledIndexing: following(status),
    moved: status.moved ?? null,
    lost: Boolean(status.lost),
  };
}

export function formatCrawlWakeupSummary(
  crawlKey: string,
  status: CrawlStatus | undefined,
  absence: CrawlAbsence,
): string {
  if (absence || !status) {
    const summary = {
      gone: `Crawl ${crawlKey}. No computer has this crawl any more.`,
      statusLost: `Crawl ${crawlKey}. Its status was lost when the damaged crawl list was set aside.`,
      leftList: `Crawl ${crawlKey} finished and left the crawl list`,
    }[absence ?? "leftList"];
    return `${summary}${status ? ` · ${crawlCounts(status, true)}` : ""}`;
  }
  const outcome = status.state === "limit_reached" ? "limit reached" : "finished";
  return `Crawl ${crawlKey} ${outcome} · ${crawlCounts(status)}`;
}

export function formatCrawlWakeupsSummary(wakeups: readonly CrawlWakeupPromptContext[]): string {
  const gone = wakeups.filter((wakeup) => wakeup.outcome === "gone").length;
  const statusLost = wakeups.filter((wakeup) => wakeup.outcome === "statusLost").length;
  const ended = wakeups.length - gone - statusLost;
  return [
    ...(ended > 0 ? [`${count(ended, "crawl")} ended`] : []),
    ...(gone > 0 ? [`${count(gone, "crawl")} gone`] : []),
    ...(statusLost > 0 ? [`${count(statusLost, "crawl")} with status lost`] : []),
    ...(wakeups.every((wakeup) => wakeup.captures === undefined) ? [] : [crawlCounts({
      captures: wakeups.reduce((total, wakeup) => total + (wakeup.captures ?? 0), 0),
      ready_captures: wakeups.reduce((total, wakeup) => total + (wakeup.readyCaptures ?? 0), 0),
      last_known: wakeups.some((wakeup) => ["leftList", "gone", "statusLost"].includes(wakeup.outcome)),
      ready_last_known: wakeups.some((wakeup) => wakeup.readyLastKnown),
    })]),
  ].join(" · ");
}
