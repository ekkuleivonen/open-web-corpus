import type { CoverageMetrics } from "@/components/tile-meters";
import type { OmniboxReply, QueryResult } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

export type PageTab = "content" | "links" | "rows";

export type HistoryEntry = {
  input: string;
  tab: PageTab;
};

export type HistoryState = {
  entries: HistoryEntry[];
  index: number;
};

export const EMPTY_HISTORY: HistoryState = { entries: [], index: -1 };

export function currentEntry(history: HistoryState): HistoryEntry | null {
  return history.index >= 0 && history.index < history.entries.length ? history.entries[history.index] : null;
}

export function canBack(history: HistoryState): boolean {
  return history.index >= 0;
}

export function canForward(history: HistoryState): boolean {
  return history.index < history.entries.length - 1;
}

export function pushHistory(history: HistoryState, input: string, tab: PageTab = "content"): HistoryState {
  const trimmed = input.trim();
  if (!trimmed) return history;
  const current = currentEntry(history);
  if (current && current.input === trimmed) {
    return current.tab === tab ? history : setHistoryTab(history, tab);
  }
  const entries = [...history.entries.slice(0, history.index + 1), { input: trimmed, tab }];
  return { entries, index: entries.length - 1 };
}

export function replaceHistory(history: HistoryState, input: string, tab?: PageTab): HistoryState {
  const trimmed = input.trim();
  if (!trimmed) return history;
  if (history.index < 0 || history.index >= history.entries.length) {
    return { entries: [{ input: trimmed, tab: tab ?? "content" }], index: 0 };
  }
  const entries = history.entries.slice();
  entries[history.index] = { input: trimmed, tab: tab ?? entries[history.index].tab };
  return { entries, index: history.index };
}

export function setHistoryTab(history: HistoryState, tab: PageTab): HistoryState {
  if (history.index < 0 || history.index >= history.entries.length) return history;
  if (history.entries[history.index].tab === tab) return history;
  const entries = history.entries.slice();
  entries[history.index] = { ...entries[history.index], tab };
  return { entries, index: history.index };
}

export function goBack(history: HistoryState): HistoryState {
  if (!canBack(history)) return history;
  return { entries: history.entries, index: history.index - 1 };
}

export function goForward(history: HistoryState): HistoryState {
  if (!canForward(history)) return history;
  return { entries: history.entries, index: history.index + 1 };
}

export const HTTP_REASONS: Record<number, string> = {
  200: "OK",
  201: "Created",
  202: "Accepted",
  204: "No Content",
  206: "Partial Content",
  301: "Moved Permanently",
  302: "Found",
  303: "See Other",
  304: "Not Modified",
  307: "Temporary Redirect",
  308: "Permanent Redirect",
  400: "Bad Request",
  401: "Unauthorised",
  403: "Forbidden",
  404: "Not Found",
  410: "Gone",
  429: "Too Many Requests",
  500: "Internal Server Error",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
};

export function formatHttpStatus(status: number): string {
  const reason = HTTP_REASONS[status];
  return reason ? `${status} ${reason}` : `HTTP ${status}`;
}

export function displayTitle(title: string | null, url: string): string {
  const cleaned = title?.trim();
  if (cleaned) return cleaned;
  try {
    const parsed = new URL(url);
    const pathname = parsed.pathname.replace(/\/+$/, "");
    if (pathname && pathname !== "/") {
      return `${parsed.host}${pathname}`;
    }
    return parsed.host || url;
  } catch {
    return url;
  }
}

const COMMON_FILE_EXTENSIONS = new Set([
  "html",
  "htm",
  "json",
  "csv",
  "tsv",
  "xml",
  "txt",
  "pdf",
  "md",
  "js",
  "css",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "svg",
  "webp",
  "ico",
  "zip",
  "gz",
  "tar",
  "sql",
]);

function hasFilterPrefix(value: string): boolean {
  const lower = value.toLowerCase();
  return lower.startsWith("site:") || lower.startsWith("page:") || lower.startsWith("pattern:");
}

function isIpv4(host: string): boolean {
  const parts = host.split(".");
  if (parts.length !== 4) return false;
  return parts.every((part) => {
    if (!/^\d{1,3}$/.test(part)) return false;
    const value = Number(part);
    return value >= 0 && value <= 255;
  });
}

function normaliseUrl(url: URL): string {
  url.hash = "";
  return url.toString();
}

export function detectUrlCandidate(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/\s/.test(trimmed) || trimmed.includes('"') || trimmed.includes("*") || hasFilterPrefix(trimmed)) {
    return null;
  }

  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(trimmed);
  if (schemeMatch) {
    const scheme = schemeMatch[1].toLowerCase();
    if (scheme !== "http" && scheme !== "https") return null;
    try {
      const parsed = new URL(trimmed);
      if (parsed.username || parsed.password || !parsed.hostname) return null;
      return normaliseUrl(parsed);
    } catch {
      return null;
    }
  }

  if (trimmed.includes("\\") || trimmed.includes("@")) return null;

  let parsed: URL;
  try {
    parsed = new URL(`https://${trimmed}`);
  } catch {
    return null;
  }
  if (parsed.username || parsed.password || !parsed.hostname) return null;

  const authority = trimmed.split(/[/?#]/, 1)[0] ?? "";
  const host = parsed.hostname;
  let accepted = false;

  if (authority.startsWith("[")) {
    accepted = host.startsWith("[");
  } else if (isIpv4(authority.split(":", 1)[0] ?? "")) {
    accepted = true;
  } else if (host === "localhost") {
    accepted = trimmed.includes(":") || trimmed.includes("/");
  } else {
    const domain = host.replace(/\.$/, "");
    if (domain.includes(".")) {
      const labels = domain.split(".");
      const validLabels = labels.every(
        (label) =>
          label.length > 0 &&
          !label.startsWith("-") &&
          !label.endsWith("-") &&
          /^[a-zA-Z0-9-]+$/.test(label),
      );
      const last = labels[labels.length - 1] ?? "";
      const validTld = last.length >= 2 && /^[a-zA-Z]+$/.test(last);
      if (validLabels && validTld) {
        const hasPath = trimmed.includes("/");
        const hasPort = authority.includes(":") || parsed.port !== "";
        if (!hasPath && !hasPort && labels.length === 2) {
          accepted = !COMMON_FILE_EXTENSIONS.has(last.toLowerCase());
        } else {
          accepted = true;
        }
      }
    }
  }

  return accepted ? normaliseUrl(parsed) : null;
}

export function isMissingHolderError(message: string): boolean {
  return /no holder could be read for\s+\S+/i.test(message);
}

export type CoverageSummary = {
  indexers: string;
  captures: string | null;
  awaiting: string | null;
  missing: string | null;
  text: string;
  uncertain: boolean;
  metrics: CoverageMetrics;
};

function coverageWarnings(coverage: string): string | null {
  const warnings = coverage.match(/\d+ computers? (?:is|are) still handing over [^.]+\.|Some computers that keep this site didn’t answer[^.]*\./g);
  return warnings?.join(" ") ?? null;
}

export function formatCoverage(reply: OmniboxReply): CoverageSummary {
  const uncertain =
    reply.indexingUncertain ||
    (reply.expected > 0 && reply.answered < reply.expected) ||
    reply.capturesReady < reply.capturesArchived ||
    reply.missing.length > 0;

  if (reply.expected === 0) {
    const label = reply.coverage.trim() || "Local index";
    return {
      indexers: label,
      captures: null,
      awaiting: null,
      missing: null,
      text: label,
      uncertain,
      metrics: {
        answeredPeers: null,
        expectedPeers: null,
        readyCaptures: reply.capturesArchived > 0 ? reply.capturesReady : null,
        archivedCaptures: reply.capturesArchived > 0 ? reply.capturesArchived : null,
        awaitingCaptures: Math.max(0, reply.capturesArchived - reply.capturesReady),
        missingSites: [...reply.missing],
        uncertain,
        detail: label,
      },
    };
  }

  const indexers = `${formatNumber(reply.answered)}/${formatNumber(reply.expected)} indexers answered`;
  const captures =
    reply.capturesArchived > 0
      ? `${formatNumber(reply.capturesReady)} of ${formatNumber(reply.capturesArchived)} archived captures`
      : null;
  const pending = Math.max(0, reply.capturesArchived - reply.capturesReady);
  const awaiting = pending > 0 ? `${count(pending, "capture")} awaiting indexing` : null;
  const missing = reply.missing.length > 0 ? `Missing sites: ${reply.missing.join(", ")}` : null;

  const parts = [indexers, captures, awaiting, missing, coverageWarnings(reply.coverage)].filter(
    (part): part is string => part !== null,
  );
  const text = parts.join(" · ");

  return {
    indexers,
    captures,
    awaiting,
    missing,
    text,
    uncertain,
    metrics: {
      answeredPeers: reply.answered,
      expectedPeers: reply.expected,
      readyCaptures: reply.capturesArchived > 0 ? reply.capturesReady : null,
      archivedCaptures: reply.capturesArchived > 0 ? reply.capturesArchived : null,
      awaitingCaptures: pending,
      missingSites: [...reply.missing],
      uncertain,
      detail: text,
    },
  };
}

function parseFormattedInteger(raw: string): number {
  return Number(raw.replaceAll(",", ""));
}

type ParsedSqlCoverage = {
  indexers: { answered: number; expected: number } | null;
  captures: { ready: number; archived: number } | null;
  awaiting: number | null;
  missing: string[];
  fallback: string | null;
  uncertain: boolean;
};

function parseSqlCoverageEntry(reply: Pick<QueryResult, "coverage" | "indexingUncertain">): ParsedSqlCoverage {
  const raw = reply.coverage?.trim() ?? "";
  const indexersMatch = /(\d[\d,]*)\s*(?:of|\/)\s*(\d[\d,]*)\s+(?:peers|indexers)\s+answered/i.exec(raw);
  const capturesMatch = /(?:Coverage:\s*)?(\d[\d,]*)\s+of\s+(\d[\d,]*)\s+archived\s+captures?/i.exec(raw);
  const awaitingMatch = /(\d[\d,]*)\s+(?:captures?\s+)?awaiting\s+indexing/i.exec(raw);
  const missingMatch = /Missing\s+sites:\s*(.+?)(?:\.\s|\.$|\s*·|$)/i.exec(raw);

  const indexers = indexersMatch
    ? { answered: parseFormattedInteger(indexersMatch[1]), expected: parseFormattedInteger(indexersMatch[2]) }
    : null;
  const captures = capturesMatch
    ? { ready: parseFormattedInteger(capturesMatch[1]), archived: parseFormattedInteger(capturesMatch[2]) }
    : null;
  const awaiting = awaitingMatch ? parseFormattedInteger(awaitingMatch[1]) : null;
  const missing = missingMatch
    ? missingMatch[1]
        .split(",")
        .map((site) => site.trim())
        .filter(Boolean)
    : [];

  const matchedAny = Boolean(indexers || captures || awaiting !== null || missing.length > 0);
  const uncertain = Boolean(
    reply.indexingUncertain ||
      (indexers && indexers.expected > 0 && indexers.answered < indexers.expected) ||
      (captures && captures.ready < captures.archived) ||
      (awaiting !== null && awaiting > 0) ||
      missing.length > 0,
  );

  return {
    indexers,
    captures,
    awaiting,
    missing,
    fallback: !matchedAny && raw ? raw : coverageWarnings(raw),
    uncertain,
  };
}

export function formatSqlCoverage(
  replies: readonly (Pick<QueryResult, "coverage" | "indexingUncertain"> | null | undefined)[],
): CoverageSummary | null {
  const entries = replies
    .filter((reply): reply is Pick<QueryResult, "coverage" | "indexingUncertain"> => Boolean(reply))
    .map(parseSqlCoverageEntry);
  if (entries.length === 0) return null;

  const uncertain = entries.some((entry) => entry.uncertain);
  const relevant = uncertain ? entries.filter((entry) => entry.uncertain) : entries;

  const indexerEntries = relevant
    .map((entry) => entry.indexers)
    .filter((item): item is { answered: number; expected: number } => item !== null && item.expected > 0);

  let chosenIndexers: { answered: number; expected: number } | null = null;
  if (indexerEntries.length > 0) {
    const partialIndexers = indexerEntries.filter((item) => item.answered < item.expected);
    const pool = partialIndexers.length > 0 ? partialIndexers : indexerEntries;
    chosenIndexers = pool.reduce((best, current) => {
      if (current.expected !== best.expected) return current.expected > best.expected ? current : best;
      return current.answered < best.answered ? current : best;
    });
  }

  const captureEntries = relevant
    .map((entry) => entry.captures)
    .filter((item): item is { ready: number; archived: number } => item !== null && item.archived > 0);

  let chosenCaptures: { ready: number; archived: number } | null = null;
  if (captureEntries.length > 0) {
    const partialCaptures = captureEntries.filter((item) => item.ready < item.archived);
    const pool = partialCaptures.length > 0 ? partialCaptures : captureEntries;
    chosenCaptures = pool.reduce((best, current) => {
      const currentGap = current.archived - current.ready;
      const bestGap = best.archived - best.ready;
      if (currentGap !== bestGap) return currentGap > bestGap ? current : best;
      return current.archived > best.archived ? current : best;
    });
  }

  let maxAwaiting = 0;
  for (const entry of relevant) {
    if (entry.awaiting !== null && entry.awaiting > maxAwaiting) {
      maxAwaiting = entry.awaiting;
    } else if (entry.captures && entry.captures.archived > entry.captures.ready) {
      maxAwaiting = Math.max(maxAwaiting, entry.captures.archived - entry.captures.ready);
    }
  }

  const missingSites: string[] = [];
  for (const entry of relevant) {
    for (const site of entry.missing) {
      if (!missingSites.includes(site)) missingSites.push(site);
    }
  }

  const fallbacks: string[] = [];
  for (const entry of relevant) {
    if (entry.fallback && !fallbacks.includes(entry.fallback)) {
      fallbacks.push(entry.fallback);
    }
  }

  const indexers = chosenIndexers
    ? `${formatNumber(chosenIndexers.answered)}/${formatNumber(chosenIndexers.expected)} indexers answered`
    : null;
  const captures = chosenCaptures
    ? `${formatNumber(chosenCaptures.ready)} of ${formatNumber(chosenCaptures.archived)} archived captures`
    : null;
  const awaiting = maxAwaiting > 0 ? `${count(maxAwaiting, "capture")} awaiting indexing` : null;
  const missing = missingSites.length > 0 ? `Missing sites: ${missingSites.join(", ")}` : null;

  const parts = [indexers, captures, awaiting, missing, ...fallbacks].filter(
    (part): part is string => part !== null && part.length > 0,
  );
  if (parts.length === 0 && !uncertain) return null;

  const text = parts.join(" · ");

  return {
    indexers: indexers ?? fallbacks[0] ?? "",
    captures,
    awaiting,
    missing,
    text,
    uncertain,
    metrics: {
      answeredPeers: chosenIndexers?.answered ?? null,
      expectedPeers: chosenIndexers?.expected ?? null,
      readyCaptures: chosenCaptures?.ready ?? null,
      archivedCaptures: chosenCaptures?.archived ?? null,
      awaitingCaptures: maxAwaiting,
      missingSites,
      uncertain,
      detail: text,
    },
  };
}
