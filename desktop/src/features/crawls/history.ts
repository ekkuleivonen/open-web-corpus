import type { Value } from "@/lib/control";

export const statuses = ["crawling", "archiving", "indexing", "completed", "failed", "cancelled"] as const;
export type Status = (typeof statuses)[number];
export type Crawl = {
  id: string;
  pattern: string;
  status: Status;
  saved: number;
  indexed: number;
  started: string;
  updated: string;
  finished: string | null;
  limit: number;
  peer: string;
  fleet: string;
};

export const pageSize = 25;
const order = {
  pattern: "pattern",
  status: "status",
  saved: "archived",
  indexed: "indexed",
  started: "started_at",
  updated: "updated_at",
  duration: "coalesce(finished_at, now()) - started_at",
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

export function quote(text: string) {
  return `'${text.replaceAll("'", "''")}'`;
}

export function historySql({ mine, pattern, status, sort, page }: History, fleet: string) {
  const conditions = [];
  if (mine) conditions.push(`fleet_id = ${quote(fleet)}`);
  if (pattern) conditions.push(`instr(lower(pattern), lower(${quote(pattern)})) > 0`);
  if (status) conditions.push(`status = ${quote(status)}`);
  const by = sort ? `${order[sort.key]} ${sort.descending ? "DESC" : "ASC"}` : "finished_at IS NULL DESC, started_at DESC";
  return `SELECT crawl, pattern, status, archived, indexed, started_at, updated_at, finished_at, capture_limit, peer, fleet_id
FROM crawls${conditions.length ? ` WHERE ${conditions.join(" AND ")}` : ""}
ORDER BY ${by}, crawl
LIMIT ${pageSize + 1} OFFSET ${(page - 1) * pageSize}`;
}

export function summaries(rows: Value[][]): Crawl[] {
  return rows.slice(0, pageSize).map(([id, pattern, status, saved, indexed, started, updated, finished, limit, peer, fleet]) => ({
    id: String(id), pattern: String(pattern), status: status as Status, saved: Number(saved), indexed: Number(indexed),
    started: String(started), updated: String(updated), finished: finished === null ? null : String(finished),
    limit: Number(limit), peer: String(peer), fleet: String(fleet),
  }));
}
