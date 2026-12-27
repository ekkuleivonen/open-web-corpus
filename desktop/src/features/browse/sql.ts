import type { Value } from "@/lib/control";
import { quote } from "@/lib/sql";

export const TIMELINE_PAGE_SIZE = 50;
export const LINKS_LIMIT = 500;
export const LINKS_ORB_LIMIT = 12;
export const ROWS_PAGE_SIZE = 100;
export const SHOWN_ROWS = 25;
const MAX_ROWS_HERE = 500;

export type RowsTable = "dom" | "json" | "csv";

export type LinkDirection = "incoming" | "outgoing";

export type LinkEntry = {
  url: string;
  anchorText: string | null;
  count: number;
};

export type SiteLinkGroup = {
  id: string;
  direction: LinkDirection;
  site: string;
  captured: boolean | null;
  count: number;
  links: LinkEntry[];
};

export type GroupedLinks = {
  groups: SiteLinkGroup[];
  displayed: SiteLinkGroup[];
  overflowCount: number;
  totalLinks: number;
};

export type TimelineChange = "changed" | "same" | "first" | "flagged";

export type TimelineCapture = {
  id: string;
  observedAt: string;
  httpStatus: number | null;
  flagged: boolean;
  flags: string[];
  redirectUrl: string | null;
  mediaType: string | null;
  format: string;
  responseTime: number | null;
  byteLength: number | null;
  hasBody: boolean;
  contentSha256: string | null;
  requestedUrl: string | null;
  peer: string;
  fleetId: string;
  change: TimelineChange;
};

export type DocumentContent = {
  text: string;
  parseError: string | null;
};

function optionalString(value: Value | undefined): string | null {
  if (value === null || value === undefined) return null;
  const text = String(value);
  return text === "" ? null : text;
}

function optionalNumber(value: Value | undefined): number | null {
  if (value === null || value === undefined || value === "") return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function parseFlags(value: Value | undefined): string[] {
  if (value === null || value === undefined || value === "") return [];
  if (Array.isArray(value)) {
    return value.map((item) => String(item).trim()).filter(Boolean);
  }
  const text = String(value).trim();
  if (!text) return [];
  try {
    const parsed: unknown = JSON.parse(text);
    if (Array.isArray(parsed)) {
      return parsed.map((item) => String(item).trim()).filter(Boolean);
    }
  } catch {
    return text.split(",").map((item) => item.trim()).filter(Boolean);
  }
  return [];
}

export function timelineSql(site: string, url: string, offset = 0): string {
  const safeOffset = Math.max(0, Math.trunc(offset));
  return `SELECT capture_id, observed_at, http_status, flagged, flags, redirect_url, media_type, format,
       response_time, byte_length, has_body, content_sha256, requested_url, peer, fleet_id,
       lead(content_sha256) OVER (ORDER BY observed_at DESC, capture_id) AS previous_hash
FROM captures
WHERE site = ${quote(site)} AND url = ${quote(url)}
ORDER BY observed_at DESC, capture_id
LIMIT ${TIMELINE_PAGE_SIZE + 1} OFFSET ${safeOffset}`;
}

export function parseTimelineCapture(row: Value[]): TimelineCapture {
  const [
    captureId,
    observedAt,
    httpStatusRaw,
    flaggedRaw,
    flagsRaw,
    redirectUrlRaw,
    mediaTypeRaw,
    formatRaw,
    responseTimeRaw,
    byteLengthRaw,
    hasBodyRaw,
    contentSha256Raw,
    requestedUrlRaw,
    peerRaw,
    fleetIdRaw,
    previousHashRaw,
  ] = row;

  const httpStatus = optionalNumber(httpStatusRaw);
  const flagged = Boolean(flaggedRaw);
  const flags = parseFlags(flagsRaw);
  const redirectUrl = optionalString(redirectUrlRaw);
  const contentSha256 = optionalString(contentSha256Raw);
  const previousHash = optionalString(previousHashRaw);

  let change: TimelineChange;
  if (flagged || httpStatus === null || redirectUrl !== null) {
    change = "flagged";
  } else if (previousHash === null) {
    change = "first";
  } else if (contentSha256 === previousHash) {
    change = "same";
  } else {
    change = "changed";
  }

  return {
    id: String(captureId ?? ""),
    observedAt: String(observedAt ?? ""),
    httpStatus,
    flagged,
    flags,
    redirectUrl,
    mediaType: optionalString(mediaTypeRaw),
    format: optionalString(formatRaw) ?? "unparsed",
    responseTime: optionalNumber(responseTimeRaw),
    byteLength: optionalNumber(byteLengthRaw),
    hasBody: Boolean(hasBodyRaw),
    contentSha256,
    requestedUrl: optionalString(requestedUrlRaw),
    peer: peerRaw === null || peerRaw === undefined ? "" : String(peerRaw),
    fleetId: fleetIdRaw === null || fleetIdRaw === undefined ? "" : String(fleetIdRaw),
    change,
  };
}

export function defaultCapture(captures: TimelineCapture[]): TimelineCapture | null {
  if (captures.length === 0) return null;
  const unflagged = captures.find((item) => !item.flagged && item.redirectUrl === null && item.httpStatus !== null);
  return unflagged ?? captures[0];
}

export function documentContentSql(site: string, captureId: string): string {
  return `SELECT d.text, d.parse_error
FROM captures c
JOIN documents d USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
LIMIT 1`;
}

export function parseDocumentContent(rows: Value[][]): DocumentContent | null {
  if (rows.length === 0) return null;
  const [textRaw, parseErrorRaw] = rows[0];
  return {
    text: textRaw === null || textRaw === undefined ? "" : String(textRaw),
    parseError: optionalString(parseErrorRaw),
  };
}

export function outgoingLinksSql(site: string, captureId: string, limit = LINKS_LIMIT): string {
  const safeLimit = Math.max(1, Math.trunc(limit));
  return `SELECT site_of(l.target_host) AS target_site, l.target_url, l.anchor_text
FROM captures c
JOIN links l USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY target_site, l.target_url, l.node_index
LIMIT ${safeLimit + 1}`;
}

export function incomingLinksSql(url: string, limit = LINKS_LIMIT): string {
  const safeLimit = Math.max(1, Math.trunc(limit));
  return `SELECT p.site, p.url, l.anchor_text
FROM pages p
JOIN links l USING (capture_id)
WHERE l.target_url = ${quote(url)}
ORDER BY p.site, p.url, l.node_index
LIMIT ${safeLimit + 1}`;
}

export function capturedSitesSql(): string {
  return `SELECT DISTINCT site
FROM hosts
WHERE pages > 0`;
}

export function parseCapturedSites(rows: Value[][]): Set<string> {
  const sites = new Set<string>();
  for (const row of rows) {
    const site = optionalString(row[0]);
    if (site) sites.add(site);
  }
  return sites;
}

export function groupLinks(
  rows: Value[][],
  direction: LinkDirection,
  capturedSites: ReadonlySet<string> | null,
  orbLimit = LINKS_ORB_LIMIT,
): GroupedLinks {
  const safeOrbLimit = Math.max(1, Math.trunc(orbLimit));
  const bySite = new Map<string, { count: number; entries: Map<string, LinkEntry> }>();
  let totalLinks = 0;

  for (const row of rows) {
    const site = optionalString(row[0]);
    const url = optionalString(row[1]);
    if (!site || !url) continue;
    const rawAnchor = optionalString(row[2]);
    const anchorText = rawAnchor ? rawAnchor.trim() || null : null;
    totalLinks += 1;

    let bucket = bySite.get(site);
    if (!bucket) {
      bucket = { count: 0, entries: new Map() };
      bySite.set(site, bucket);
    }
    bucket.count += 1;
    const entryKey = `${url}\0${anchorText ?? ""}`;
    const existing = bucket.entries.get(entryKey);
    if (existing) {
      existing.count += 1;
    } else {
      bucket.entries.set(entryKey, { url, anchorText, count: 1 });
    }
  }

  const prefix = direction === "incoming" ? "in" : "out";
  const groups: SiteLinkGroup[] = Array.from(bySite.entries())
    .map(([site, bucket]) => ({
      id: `${prefix}:${site}`,
      direction,
      site,
      captured: direction === "incoming" ? true : capturedSites === null ? null : capturedSites.has(site),
      count: bucket.count,
      links: Array.from(bucket.entries.values()).sort((a, b) => {
        if (a.url !== b.url) return a.url < b.url ? -1 : 1;
        const anchorA = a.anchorText ?? "";
        const anchorB = b.anchorText ?? "";
        if (anchorA !== anchorB) return anchorA < anchorB ? -1 : 1;
        return 0;
      }),
    }))
    .sort((a, b) => {
      if (b.count !== a.count) return b.count - a.count;
      return a.site < b.site ? -1 : a.site > b.site ? 1 : 0;
    });

  const displayed = groups.slice(0, safeOrbLimit);
  return {
    groups,
    displayed,
    overflowCount: Math.max(0, groups.length - displayed.length),
    totalLinks,
  };
}

export function rowsTableForFormat(format: string): RowsTable | null {
  if (format === "html" || format === "xml") return "dom";
  if (format === "json") return "json";
  if (format === "csv" || format === "tsv") return "csv";
  return null;
}

export function parseRowCount(rows: Value[][]): number | null {
  if (rows.length === 0) return null;
  return optionalNumber(rows[0][0]);
}

export function rowCountSql(site: string, captureId: string, table: RowsTable): string {
  return `SELECT count(*) AS total
FROM captures c
JOIN ${table} e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}`;
}

export function domRowsSql(site: string, captureId: string, offset = 0, limit = ROWS_PAGE_SIZE): string {
  const safeOffset = Math.max(0, Math.trunc(offset));
  const safeLimit = Math.max(1, Math.trunc(limit));
  return `SELECT e.node_index, e.depth, e.kind, e.name, e.attributes, substr(e.text, 1, 500) AS text
FROM captures c
JOIN dom e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.node_index
LIMIT ${safeLimit + 1} OFFSET ${safeOffset}`;
}

export function jsonRowsSql(site: string, captureId: string, offset = 0, limit = ROWS_PAGE_SIZE): string {
  const safeOffset = Math.max(0, Math.trunc(offset));
  const safeLimit = Math.max(1, Math.trunc(limit));
  return `SELECT e.value_index, e.parent_index, e.path, e.array_indices, e.kind, substr(e.raw, 1, 500) AS raw
FROM captures c
JOIN json e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.value_index
LIMIT ${safeLimit + 1} OFFSET ${safeOffset}`;
}

export function csvRowsSql(site: string, captureId: string, offset = 0, limit = ROWS_PAGE_SIZE): string {
  const safeOffset = Math.max(0, Math.trunc(offset));
  const safeLimit = Math.max(1, Math.trunc(limit));
  return `SELECT e.row_index, e.cells, substr(e.raw, 1, 500) AS raw
FROM captures c
JOIN csv e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.row_index
LIMIT ${safeLimit + 1} OFFSET ${safeOffset}`;
}

export function rowsDraftSql(site: string, captureId: string, table: RowsTable): string {
  if (table === "dom") {
    return `SELECT e.node_index, e.depth, e.kind, e.name, e.attributes, e.text
FROM captures c
JOIN dom e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.node_index
LIMIT ${ROWS_PAGE_SIZE}`;
  }
  if (table === "json") {
    return `SELECT e.value_index, e.parent_index, e.path, e.array_indices, e.kind, e.raw
FROM captures c
JOIN json e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.value_index
LIMIT ${ROWS_PAGE_SIZE}`;
  }
  return `SELECT e.row_index, e.cells, e.raw
FROM captures c
JOIN csv e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(captureId)}
ORDER BY e.row_index
LIMIT ${ROWS_PAGE_SIZE}`;
}

function wrapped(sql: string): string {
  return `(\n${sql}\n) AS found`;
}

export function rowsSql(sql: string, url: string, here: boolean): string {
  return `SELECT * FROM ${wrapped(sql)}\nWHERE url ${here ? "=" : "<>"} ${quote(url)}\nORDER BY ${here ? "1" : "url, 1"}\nLIMIT ${here ? MAX_ROWS_HERE : SHOWN_ROWS}`;
}

export function countSql(sql: string, url: string): string {
  return `SELECT count(*) AS total, count(DISTINCT url) AS pages, count(*) FILTER (WHERE url = ${quote(url)}) AS here FROM ${wrapped(sql)}`;
}
