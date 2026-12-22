import type { Value } from "@/lib/control";
import type { Crawl } from "./history";
import { quote } from "@/lib/sql";

const conditions = {
  "No response": "http_status IS NULL",
  "1xx": "http_status BETWEEN 100 AND 199",
  "2xx": "http_status BETWEEN 200 AND 299",
  "3xx": "http_status BETWEEN 300 AND 399",
  "4xx": "http_status BETWEEN 400 AND 499",
  "5xx": "http_status BETWEEN 500 AND 599",
  Other: "(http_status < 100 OR http_status > 599)",
};
export type Outcome = keyof typeof conditions;
export const outcomes = Object.keys(conditions) as Outcome[];
export type CaptureFilters = { outcome: Outcome | ""; flagged: boolean; url?: string };
export const previewSize = 15;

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

export function capturesSql(crawl: Window, { outcome, flagged, url }: CaptureFilters, preview = false) {
  const match = captureWhere(crawl);
  if (!match) return null;
  const where = [match];
  if (outcome) where.push(conditions[outcome]);
  if (flagged) where.push("flagged");
  const trimmedUrl = url?.trim().toLowerCase();
  if (trimmedUrl) {
    const escaped = trimmedUrl.replace(/[\\%_]/g, "\\$&");
    where.push(`lower(url) LIKE ${quote(`%${escaped}%`)} ESCAPE '\\'`);
  }
  return `SELECT observed_at, url, http_status, flags${preview ? "" : ", peer, fleet_id, capture_id"}
FROM captures
WHERE ${where.join(" AND ")}
ORDER BY observed_at DESC, capture_id
LIMIT ${preview ? previewSize : 1000}`;
}

const intervals = 80;
const maxGroups = 8192;

export function activitySql(crawl: Window) {
  const match = captureWhere(crawl);
  if (!match) return null;
  const counts = ["flagged", ...Object.values(conditions)].map((test) => `count(CASE WHEN ${test} THEN 1 END)`);
  return `WITH timed AS (
  SELECT peer, fleet_id, flagged, http_status, CAST(observed_at AS BIGINT) / 1000000 AS ms
  FROM captures WHERE ${match}
), span AS (
  SELECT *, min(ms) OVER () AS first_ms, max(ms) OVER () AS last_ms FROM timed
)
SELECT first_ms, last_ms, (ms - first_ms) / ((last_ms - first_ms) / ${intervals} + 1) AS bucket,
       peer, fleet_id, count(*), ${counts.join(",\n       ")}
FROM span GROUP BY first_ms, last_ms, bucket, peer, fleet_id
LIMIT ${maxGroups + 1}`;
}

export type Fetcher = { peer: string; fleet: string; captures: number };
function participation() {
  return { captures: 0, peers: new Map<string, Fetcher>() };
}

export function activity(rows: Value[][]) {
  if (rows.length > maxGroups) throw new Error("Too many fetching peers and intervals to summarise. Open in SQL to investigate.");
  const first = Number(rows[0]?.[0]);
  const last = Number(rows[0]?.[1]);
  const width = Math.floor((last - first) / intervals) + 1;
  const buckets = Array.from({ length: rows.length ? Math.floor((last - first) / width) + 1 : 0 }, participation);
  const total = participation();
  const counts = outcomes.map(() => 0);
  let flagged = 0;
  for (const [, , bucket, id, fleet, n, flags, ...http] of rows) {
    const peer = String(id);
    for (const part of [total, buckets[Number(bucket)]]) {
      part.captures += Number(n);
      const captures = (part.peers.get(peer)?.captures ?? 0) + Number(n);
      part.peers.set(peer, { peer, fleet: String(fleet), captures });
    }
    flagged += Number(flags);
    http.forEach((value, index) => { counts[index] += Number(value); });
  }
  return { first, width, buckets, total, flagged, counts };
}
