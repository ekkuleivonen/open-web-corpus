import type { FleetCrawl, CrawlStatus } from "@/lib/control";

export const statuses = {
  StillCollecting: "Still collecting",
  LimitReached: "Limit reached",
  Finished: "Finished",
  Unknown: "Progress unknown",
  Unavailable: "Progress unavailable",
  Pending: "Checking…",
};

export type Status = keyof typeof statuses;
export type Crawl = FleetCrawl & {
  id: string;
  status: Status;
  progress?: CrawlStatus;
  saved: number | null;
  indexed: number | null;
  updated: string | null;
  ended: string | null;
};

export function crawlKey({ site, name }: FleetCrawl) {
  return `${site}/${name}`;
}

export function validKey(key: string) {
  const parts = key.split("/");
  return parts.length === 2 && parts.every((part) => part.trim() && !/\p{Cc}/u.test(part) && new TextEncoder().encode(part).length <= 256);
}

export function summary(fleetCrawl: FleetCrawl, progress: CrawlStatus | null | undefined): Crawl {
  const crawl = progress?.state === "Unknown" ? undefined : progress;
  const saved = crawl?.archive_answered ? crawl.captures : null;
  const indexed = saved === null || !crawl || (crawl.indexers > 0 && !crawl.index_answered) ? null : crawl.ready_captures;
  return {
    ...fleetCrawl,
    id: crawlKey(fleetCrawl),
    pattern: crawl?.pattern ?? fleetCrawl.pattern,
    from: crawl?.from ?? fleetCrawl.from,
    limit: crawl?.limit ?? fleetCrawl.limit,
    began: crawl?.began ?? fleetCrawl.began,
    ended: crawl?.ended ?? null,
    updated: crawl?.updated ?? null,
    progress: progress ?? undefined,
    status: progress?.state ?? (progress === null ? "Unavailable" : "Pending"),
    saved, indexed,
  };
}

const perSecond = BigInt(1_000_000_000);
const perMillisecond = BigInt(1_000_000);

export function timestamp(nanos: string) {
  const value = BigInt(nanos);
  const fraction = (value % perSecond + perSecond) % perSecond;
  const seconds = new Date(Number((value - fraction) / perMillisecond)).toISOString();
  return seconds.replace(".000Z", `.${String(fraction).padStart(9, "0")}Z`);
}

function elapsed({ began, ended, status }: Crawl, now: number) {
  if (!began || (!ended && status !== "StillCollecting")) return null;
  return (ended ? BigInt(ended) : BigInt(now) * perMillisecond) - BigInt(began);
}

export function duration(crawl: Crawl, now: number) {
  const nanos = elapsed(crawl, now);
  if (nanos === null) return "—";
  const seconds = Math.max(0, Number(nanos / perSecond));
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  return `${Math.floor(seconds / 3600)}h ${Math.floor(seconds / 60) % 60}m`;
}

export const pageSize = 25;
const order = {
  pattern: (row: Crawl) => row.pattern ?? row.id,
  status: (row: Crawl) => statuses[row.status],
  saved: (row: Crawl) => row.saved,
  indexed: (row: Crawl) => row.indexed,
  started: (row: Crawl) => row.began ? BigInt(row.began) : null,
  updated: (row: Crawl) => row.updated ? BigInt(row.updated) : null,
  duration: elapsed,
};
export type SortKey = keyof typeof order;
export type History = {
  mine: boolean;
  pattern: string;
  status: string;
  sort: { key: SortKey; descending: boolean } | null;
  page: number;
};
export const initialHistory: History = { mine: false, pattern: "", status: "", sort: null, page: 1 };

export function changeHistory(history: History, change: Partial<History>) {
  return { ...history, page: 1, ...change };
}

export function historyPage(crawls: Crawl[], history: History, peer: string, selected: string | null, now: number) {
  const { mine, pattern, status, sort } = history;
  const search = pattern.trim().toLowerCase();
  const by = order[sort?.key ?? "started"];
  const matches = crawls.filter((row) => (!mine || row.starter === peer) && (!status || row.status === status)
    && (row.pattern?.toLowerCase().includes(search) || row.id.toLowerCase().includes(search)));
  matches.sort((a, b) => {
    if (!sort) {
      const active = Number(b.status === "StillCollecting") - Number(a.status === "StillCollecting");
      if (active) return active;
    }
    const left = by(a, now);
    const right = by(b, now);
    if (left === right) return Number(a.id > b.id) - Number(a.id < b.id);
    if (left === null || right === null) return left === null ? 1 : -1;
    return (left < right ? -1 : 1) * (sort?.descending === false ? 1 : -1);
  });
  const index = matches.findIndex((row) => row.id === selected);
  const pages = Math.max(1, Math.ceil(matches.length / pageSize));
  const page = index < 0 ? Math.min(history.page, pages) : Math.floor(index / pageSize) + 1;
  return { rows: matches.slice((page - 1) * pageSize, page * pageSize), page, pages, crawl: matches[index] };
}
