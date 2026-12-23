import { Download } from "lucide-react";
import { type ReactNode, useMemo } from "react";
import { useOptionalResearch } from "@/app/research";
import { CoverageStamp } from "@/components/tile-meters";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { OmniboxReply } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { count } from "@/lib/text";
import { displayTitle, formatCoverage } from "./history";

export type ResultsListProps = {
  reply: OmniboxReply;
  query?: string;
  onOpenUrl: (url: string) => void;
};

const FILTER_PREFIX = /^(?:site|page|pattern):/i;
const BOOLEAN_OPERATOR = /^(?:AND|OR|NOT)$/i;

function extractSearchTerms(query: string | undefined): string[] {
  if (!query) return [];
  const rawTokens = query.match(/"[^"]+"|\S+/g) ?? [];
  const terms: string[] = [];
  for (const raw of rawTokens) {
    if (FILTER_PREFIX.test(raw)) continue;
    const unquoted = raw.replace(/^"+|"+$/g, "").trim();
    if (!unquoted || FILTER_PREFIX.test(unquoted) || BOOLEAN_OPERATOR.test(unquoted)) continue;
    const parts = unquoted.split(/\s+/).filter((part) => part.length >= 2 && !FILTER_PREFIX.test(part));
    for (const part of parts) {
      const lower = part.toLowerCase();
      if (!terms.includes(lower)) terms.push(lower);
    }
  }
  return terms.sort((a, b) => b.length - a.length);
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function renderSnippet(snippet: string, terms: string[]): ReactNode {
  if (terms.length === 0) return snippet;
  const matcher = new RegExp(`(${terms.map(escapeRegExp).join("|")})`, "gi");
  const parts = snippet.split(matcher);
  if (parts.length <= 1) return snippet;
  return parts.map((part, index) =>
    index % 2 === 1 ? (
      <mark key={index} className="rounded-xs bg-warning/25 px-0.5 font-medium text-foreground">
        {part}
      </mark>
    ) : (
      part
    ),
  );
}

export function ResultsList({ reply, query, onOpenUrl }: ResultsListProps) {
  const research = useOptionalResearch();
  const coverage = formatCoverage(reply);
  const siteCount = new Set(reply.results.map((hit) => hit.site)).size;
  const searchTerms = useMemo(() => extractSearchTerms(query), [query]);

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-auto">
      <div
        role="status"
        className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 border-b bg-panel px-4 py-2 text-xs"
      >
        <span className="font-medium text-foreground">
          {count(reply.results.length, "page")} across {count(siteCount, "site")}
        </span>
        <div className="flex items-center gap-2">
          {reply.results.length > 0 && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              onClick={() =>
                void exportCsv(
                  "owc-results.csv",
                  toCsv(
                    ["url", "title", "site", "format", "captures", "observed_at"],
                    reply.results.map((hit) => [
                      hit.url,
                      hit.title ?? "",
                      hit.site,
                      hit.format,
                      hit.captures,
                      hit.observedAt,
                    ]),
                  ),
                )
              }
            >
              <Download />
              Export CSV
            </Button>
          )}
          <CoverageStamp metrics={coverage.metrics} />
        </div>
      </div>

      {reply.results.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center">
          <p className="text-sm font-medium text-foreground">No matching pages.</p>
          <p className={`text-xs ${coverage.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
            {coverage.text}
          </p>
        </div>
      ) : (
        <ul className="divide-y">
          {reply.results.map((hit) => (
            <li key={hit.url}>
              <button
                type="button"
                onClick={(event) => {
                  if (research && (event.metaKey || event.ctrlKey)) {
                    research.openBrowse(hit.url, { newResearch: true });
                    return;
                  }
                  onOpenUrl(hit.url);
                }}
                className="flex w-full px-4 py-3 text-left transition-colors hover:bg-accent/60 focus-visible:bg-accent/60"
              >
                <div className="flex min-w-0 max-w-3xl flex-1 flex-col gap-1">
                  <span className="text-sm font-semibold text-foreground wrap-anywhere">
                    {displayTitle(hit.title, hit.url)}
                  </span>
                  <span className="flex flex-wrap items-baseline gap-x-1.5 text-xs text-muted-foreground">
                    <span className="font-mono text-[11px] wrap-anywhere">{hit.url}</span>
                    <span className="rounded border bg-muted px-1 py-px font-mono text-[10px] font-medium text-muted-foreground uppercase">
                      {hit.format}
                    </span>
                    <span aria-hidden="true">·</span>
                    <span>{count(hit.captures, "capture")}</span>
                    <span aria-hidden="true">·</span>
                    <Timestamp value={hit.observedAt} short />
                  </span>
                  {hit.snippet && (
                    <p className="line-clamp-2 text-[13px] leading-relaxed text-foreground/80 wrap-anywhere">
                      {renderSnippet(hit.snippet, searchTerms)}
                    </p>
                  )}
                </div>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
