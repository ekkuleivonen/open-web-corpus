import type { CrawlStatus } from "@/lib/control";
import { formatNumber } from "@/lib/text";

export const statuses = {
  collecting: "Collecting",
  waiting: "Waiting",
  gone: "No computer has this crawl any more.",
  limit_reached: "Limit reached",
  finished: "Finished",
};

export type Status = CrawlStatus["state"];
export type Crawl = CrawlStatus & { id: string };

export function crawlLabel(crawl: CrawlStatus) {
  return crawl.reason ?? statuses[crawl.state];
}

export function crawlCounts(
  crawl: Pick<CrawlStatus, "captures" | "ready_captures" | "last_known" | "ready_last_known">,
  stale = false,
) {
  const collected = stale || crawl.last_known ? " (last known)" : "";
  const ready = stale || crawl.ready_last_known ? " (last known)" : "";
  return `${formatNumber(crawl.captures)} collected${collected} · ${formatNumber(crawl.ready_captures)} ready to query${ready}`;
}

export function following(crawl: CrawlStatus) {
  if (crawl.state === "gone") return false;
  return (crawl.state !== "finished" && crawl.state !== "limit_reached")
    || crawl.last_known || crawl.ready_last_known || crawl.ready_captures !== crawl.captures;
}

const perSecond = BigInt(1_000_000_000);
const perMillisecond = BigInt(1_000_000);

export function timestamp(nanos: string) {
  const value = BigInt(nanos);
  const fraction = (value % perSecond + perSecond) % perSecond;
  const seconds = new Date(Number((value - fraction) / perMillisecond)).toISOString();
  return seconds.replace(".000Z", `.${String(fraction).padStart(9, "0")}Z`);
}

function elapsed({ began, ended }: Crawl, now: number) {
  return (ended ? BigInt(ended) : BigInt(now) * perMillisecond) - BigInt(began);
}

export function duration(crawl: Crawl, now: number) {
  const nanos = elapsed(crawl, now);
  const seconds = Math.max(0, Number(nanos / perSecond));
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  return `${Math.floor(seconds / 3600)}h ${Math.floor(seconds / 60) % 60}m`;
}

export const pageSize = 25;
const order = {
  pattern: (row: Crawl) => row.pattern,
  status: (row: Crawl) => crawlLabel(row),
  collected: (row: Crawl) => row.captures,
  ready: (row: Crawl) => row.ready_captures,
  started: (row: Crawl) => BigInt(row.began),
  updated: (row: Crawl) => BigInt(row.updated),
  duration: elapsed,
};
export type SortKey = keyof typeof order;
export type History = {
  pattern: string;
  status: string;
  sort: { key: SortKey; descending: boolean } | null;
  page: number;
};
export const initialHistory: History = { pattern: "", status: "", sort: null, page: 1 };

export function changeHistory(history: History, change: Partial<History>) {
  return { ...history, page: 1, ...change };
}

export function historyPage(crawls: Crawl[], history: History, selected: string | null, now: number) {
  const { pattern, status, sort } = history;
  const search = pattern.trim().toLowerCase();
  const by = order[sort?.key ?? "started"];
  const matches = crawls.filter((row) => (!status || row.state === status)
    && (row.pattern.toLowerCase().includes(search) || row.id.toLowerCase().includes(search)));
  matches.sort((a, b) => {
    if (!sort) {
      const active = Number(!b.ended) - Number(!a.ended);
      if (active) return active;
    }
    const left = by(a, now);
    const right = by(b, now);
    if (left === right) return Number(a.id > b.id) - Number(a.id < b.id);
    return (left < right ? -1 : 1) * (sort?.descending === false ? 1 : -1);
  });
  const index = matches.findIndex((row) => row.id === selected);
  const pages = Math.max(1, Math.ceil(matches.length / pageSize));
  const page = index < 0 ? Math.min(history.page, pages) : Math.floor(index / pageSize) + 1;
  return { rows: matches.slice((page - 1) * pageSize, page * pageSize), page, pages, crawl: matches[index] };
}
