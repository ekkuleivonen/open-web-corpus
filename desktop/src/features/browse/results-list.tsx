import { Download, SquareTerminal } from "lucide-react";
import { useMemo } from "react";
import { useOptionalResearch } from "@/app/research";
import { CoverageStamp } from "@/components/tile-meters";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { OmniboxReply } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { quote } from "@/lib/sql";
import { count } from "@/lib/text";
import { displayTitle, formatCoverage } from "./history";
import { markPhrases, onlySites, searchedPhrases, searchedText } from "@/features/browse/search-words";

export type ResultsListProps = {
  reply: OmniboxReply;
  query?: string;
  onOpenUrl: (url: string) => void;
};

const MOST_RESULTS = 50;

export function ResultsList({ reply, query, onOpenUrl }: ResultsListProps) {
  const research = useOptionalResearch();
  const coverage = formatCoverage(reply);
  const sites = [...new Set(reply.results.map((hit) => hit.site))];
  const phrases = useMemo(() => searchedPhrases(query), [query]);
  const capped = reply.results.length >= MOST_RESULTS;
  const shown = capped ? (phrases.length > 0 ? "Best " : "First ") : "";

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
        <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center">
          <p className="text-sm font-medium text-foreground">No matching pages.</p>
          {phrases.length > 0 && <p className="text-xs text-muted-foreground">Search matches whole words. Try fewer, or other forms.</p>}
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
