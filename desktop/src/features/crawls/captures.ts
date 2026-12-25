import type { Value } from "@/lib/control";
import type { Crawl } from "./history";
import { quote } from "@/lib/sql";

export type CaptureFilters = { flagged: boolean; url: string };
const limits = { preview: "\nLIMIT 15", editor: "\nLIMIT 1000", all: "" };
export const captureColumns = ["observed_at", "url", "http_status", "flags", "peer", "fleet_id", "capture_id"];

type Window = Pick<Crawl, "site" | "pattern" | "began" | "ended">;

function captureWhere({ site, pattern, began, ended }: Window) {
  if (!site || !pattern || !began) return null;
  const parts = /^(?:https?:\/\/)?(\*\.)?(\[[^\]]+\]|[^:/?#*]+)(?::\d+)?(\/.*)?$/.exec(pattern);
  if (!parts) return null;
  const [, subdomains, host, path = "/"] = parts;
  const hostname = `host = ${quote(host)}`;
  const regex = path.split(/\*+/).map((literal) => literal.replace(/[.+?^${}()|[\]\\]/g, "\\$&")).join(".*");
  const where = [
    `site = ${quote(site)}`,
    `CAST(observed_at AS BIGINT) >= ${BigInt(began)}`,
    ...(ended == null ? [] : [`CAST(observed_at AS BIGINT) <= ${BigInt(ended)}`]),
    "(url LIKE 'https://%' OR url LIKE 'http://%')",
    subdomains ? `(${hostname} OR ends_with(host, ${quote(`.${host}`)}))` : hostname,
    `regexp_like(path || coalesce('?' || query, ''), ${quote(`^${regex}$`)})`,
  ];
  return where.join(" AND ");
}

export function capturesSql(crawl: Window, { flagged, url }: CaptureFilters, wanted: keyof typeof limits = "editor") {
  const match = captureWhere(crawl);
  if (!match) return null;
  const where = [match];
  if (flagged) where.push("flagged");
  const trimmedUrl = url.trim().toLowerCase();
  if (trimmedUrl) {
    const escaped = trimmedUrl.replace(/[\\%_]/g, "\\$&");
    where.push(`lower(url) LIKE ${quote(`%${escaped}%`)} ESCAPE '\\'`);
  }
  return `SELECT ${captureColumns.slice(0, wanted === "preview" ? 4 : undefined).join(", ")}
FROM captures
WHERE ${where.join(" AND ")}
ORDER BY observed_at DESC, capture_id${limits[wanted]}`;
}

export function shortUrl(url: string, pattern: string) {
  const { host, pathname, search } = new URL(url);
  return (/^(?:https?:\/\/)?\*\./.test(pattern) ? host : "") + pathname + search;
}

export const intervals = 40;
const maxGroups = 8192;

export function activitySql(crawl: Window) {
  const match = captureWhere(crawl);
  if (!match) return null;
  return `WITH timed AS (
  SELECT peer, CAST(observed_at AS BIGINT) / 1000000 AS ms
  FROM captures WHERE ${match}
), span AS (
  SELECT *, min(ms) OVER () AS first_ms, max(ms) OVER () AS last_ms FROM timed
)
SELECT first_ms, last_ms, (ms - first_ms) / ((last_ms - first_ms) / ${intervals} + 1) AS bucket, peer, count(*)
FROM span GROUP BY first_ms, last_ms, bucket, peer
LIMIT ${maxGroups + 1}`;
}

export type Activity = { first: number; width: number; buckets: number[]; total: number; peers: number[] };

export function activity(rows: Value[][]): Activity {
  if (rows.length > maxGroups) throw new Error("Too many peers and intervals to summarise. Open in SQL to investigate.");
  const first = Number(rows[0]?.[0]);
  const last = Number(rows[0]?.[1]);
  const width = Math.floor((last - first) / intervals) + 1;
  const buckets = Array<number>(rows.length ? Math.floor((last - first) / width) + 1 : 0).fill(0);
  const peers = new Map<string, number>();
  let total = 0;
  for (const [, , bucket, id, captures] of rows) {
    const peer = String(id);
    buckets[Number(bucket)] += Number(captures);
    peers.set(peer, (peers.get(peer) ?? 0) + Number(captures));
    total += Number(captures);
  }
  return { first, width, buckets, total, peers: [...peers.values()] };
}

export function median(values: number[]) {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = sorted.length >> 1;
  return Math.round(sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2);
}
