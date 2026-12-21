import type { Value } from "@/lib/control";
import { quote } from "@/lib/sql";

export const TIMELINE_PAGE_SIZE = 50;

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
