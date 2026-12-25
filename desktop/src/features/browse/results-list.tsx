import { Download, SquareTerminal, UserPlus, Workflow } from "lucide-react";
import { useMemo } from "react";
import { useOptionalResearch } from "@/app/research";
import { openNewCrawl } from "@/app/session";
import { AgentIcon } from "@/components/icons/agent-icon";
import { CoverageStamp } from "@/components/tile-meters";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { NewCrawl, OmniboxReply } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { quote } from "@/lib/sql";
import { count, formatNumber } from "@/lib/text";
import { displayTitle, formatCoverage } from "./history";
import { markPhrases, onlySites, searchedPhrases, searchedText } from "@/features/browse/search-words";

export type ResultsListProps = {
  reply: OmniboxReply;
  query?: string;
  solo?: boolean;
  onOpenUrl: (url: string) => void;
};

const MOST_RESULTS = 50;

export function initialCrawlFromQuery(query: string | undefined): NewCrawl {
  const unquoted = (query ?? "").replace(/"[^"]*"?/g, " ");
  const patternMatch = /(?:^|\s)pattern:(\S+)/i.exec(unquoted);
  if (patternMatch?.[1]) {
    return { pattern: patternMatch[1], from: null, limit: null };
  }
  const siteMatch = /(?:^|\s)site:(\S+)/i.exec(unquoted);
  if (siteMatch?.[1]) {
    return { pattern: "", from: siteMatch[1], limit: null };
  }
  const pageMatch = /(?:^|\s)page:(\S+)/i.exec(unquoted);
  if (pageMatch?.[1]) {
    return { pattern: "", from: pageMatch[1], limit: null };
  }
  return { pattern: "", from: null, limit: null };
}

export function emptySearchPrompt(query: string | undefined, reply: OmniboxReply): string {
  const trimmed = query?.trim();
  const scopeNote =
    reply.capturesArchived > 0
      ? ` (${formatNumber(reply.capturesReady)} of ${formatNumber(reply.capturesArchived)} archived captures)`
      : " (no archived captures yet)";
  if (trimmed) {
    return reply.capturesArchived > 0
      ? `No pages matched "${trimmed}"${scopeNote}. Check the corpus or suggest a crawl.`
      : `No pages matched "${trimmed}"${scopeNote}. Suggest pages to crawl.`;
  }
  return reply.capturesArchived > 0
    ? `No matching pages were found${scopeNote}. Check the corpus or suggest a crawl.`
    : `No matching pages were found${scopeNote}. Suggest pages to crawl.`;
}

function emptySearchHint(phrases: string[][], reply: OmniboxReply, solo: boolean): string {
  if (reply.capturesArchived === 0) {
    return solo
      ? "This peer has no archived captures yet. Start a crawl to add pages."
      : "No archived captures are in this corpus yet. Start a crawl to add pages.";
  }
  const wordCount = phrases.reduce((sum, phrase) => sum + phrase.length, 0);
  if (wordCount === 0) {
    return "No captured pages matched this filter.";
  }
  if (solo && reply.capturesArchived <= 10) {
    return `This peer holds ${count(reply.capturesArchived, "archived capture")} so far. Search matches whole words in captured pages.`;
  }
  if (wordCount <= 1) {
    return "Search matches whole words. Try another form, or collect more pages.";
  }
  return "Search matches whole words. Try fewer words, other forms, or collect more pages.";
}

export function ResultsList({ reply, query, solo = false, onOpenUrl }: ResultsListProps) {
  const research = useOptionalResearch();
  const coverage = formatCoverage(reply);
  const sites = [...new Set(reply.results.map((hit) => hit.site))];
  const phrases = useMemo(() => searchedPhrases(query), [query]);
  const capped = reply.results.length >= MOST_RESULTS;
  const shown = capped ? (phrases.length > 0 ? "Best " : "First ") : "";
  const hint = useMemo(() => emptySearchHint(phrases, reply, solo), [phrases, reply, solo]);

  const openSql = (newResearch: boolean) => {
    const where = /(?:^|\s)site:/i.test(query ?? "") ? `\nWHERE site IN (${sites.map(quote).join(", ")})` : "";
    research?.openSql(
      `SELECT url, title, score, snippet\nFROM search(${quote(searchedText(query))})${where}\nORDER BY score DESC\nLIMIT ${MOST_RESULTS}`,
      { run: true, newResearch },
    );
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-auto">
      <div
        role="status"
        className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 border-b bg-panel px-4 py-2 text-xs"
      >
        <span className="font-medium text-foreground">
          {shown}{count(reply.results.length, "page")} across {count(sites.length, "site")}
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
          {research && phrases.length > 0 && reply.results.length > 0 && onlySites(query) && (
            <Button type="button" size="xs" variant="outline" onClick={(event) => openSql(event.metaKey || event.ctrlKey)}>
              <SquareTerminal />
              Open in SQL
            </Button>
          )}
          <CoverageStamp metrics={coverage.metrics} />
        </div>
      </div>

      {reply.results.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center p-8 text-center">
          <div className="flex flex-col items-center gap-2">
            <p className="text-sm font-medium text-foreground">No matching pages.</p>
            <p className="max-w-lg text-xs text-muted-foreground text-balance">{hint}</p>
            {research && (
              <div className="mt-2 mb-1 flex flex-wrap items-center justify-center gap-2">
                <Button
                  type="button"
                  size="sm"
                  onClick={() => openNewCrawl(research.scope, initialCrawlFromQuery(query))}
                >
                  <Workflow />
                  Start a crawl
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={(event) =>
                    research.openAgent({
                      draft: emptySearchPrompt(query, reply),
                      send: true,
                      newResearch: event.metaKey || event.ctrlKey,
                    })
                  }
                >
                  <AgentIcon />
                  Ask Agent
                </Button>
              </div>
            )}
            <p className={`text-xs ${coverage.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
              {coverage.text}
            </p>
          </div>
          {research && solo && (
            <div className="mt-7 flex w-full max-w-lg flex-wrap items-center justify-between gap-3 rounded-[var(--control-radius)] border bg-panel/60 px-3.5 py-2.5 text-left">
              <div className="min-w-0 flex-1 space-y-0.5">
                <p className="text-xs font-medium text-foreground">Searching only this computer</p>
                <p className="text-xs text-muted-foreground">
                  Join a network to search pages other peers have already captured.
                </p>
              </div>
              <Button
                type="button"
                size="xs"
                variant="outline"
                className="shrink-0 border-info/30 text-info-foreground hover:bg-info/10"
                onClick={() => research.openOperational("network")}
              >
                <UserPlus />
                Join a network
              </Button>
            </div>
          )}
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
                    {markPhrases(displayTitle(hit.title, hit.url), phrases)}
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
                      {markPhrases(hit.snippet, phrases)}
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
