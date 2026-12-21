import type { OmniboxReply } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";

export type HistoryEntry = {
  input: string;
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
  return history.index > 0;
}

export function canForward(history: HistoryState): boolean {
  return history.index >= 0 && history.index < history.entries.length - 1;
}

export function pushHistory(history: HistoryState, input: string): HistoryState {
  const trimmed = input.trim();
  if (!trimmed) return history;
  const current = currentEntry(history);
  if (current && current.input === trimmed) return history;
  const entries = [...history.entries.slice(0, history.index + 1), { input: trimmed }];
  return { entries, index: entries.length - 1 };
}

export function replaceHistory(history: HistoryState, input: string): HistoryState {
  const trimmed = input.trim();
  if (!trimmed) return history;
  if (history.index < 0 || history.index >= history.entries.length) {
    return { entries: [{ input: trimmed }], index: 0 };
  }
  const entries = history.entries.slice();
  entries[history.index] = { input: trimmed };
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
};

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

  const parts = [indexers, captures, awaiting, missing].filter((part): part is string => part !== null);

  return {
    indexers,
    captures,
    awaiting,
    missing,
    text: parts.join(" · "),
    uncertain,
  };
}
