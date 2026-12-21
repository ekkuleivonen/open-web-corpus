import { AlertTriangle } from "lucide-react";
import { Timestamp } from "@/components/timestamp";
import type { OmniboxReply } from "@/lib/control";
import { count } from "@/lib/text";
import { formatCoverage } from "./history";

export type ResultsListProps = {
  reply: OmniboxReply;
  onOpenUrl: (url: string) => void;
};

export function ResultsList({ reply, onOpenUrl }: ResultsListProps) {
  const coverage = formatCoverage(reply);
  const siteCount = new Set(reply.results.map((hit) => hit.site)).size;
  const secondaryNotes = [
    coverage.captures && (coverage.uncertain || coverage.awaiting) ? coverage.captures : null,
    coverage.awaiting,
    coverage.missing,
  ].filter((note): note is string => note !== null);

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-auto">
      <div
        role="status"
        className={`flex flex-wrap items-center gap-x-2 gap-y-1 border-b bg-panel px-5 py-2.5 text-xs ${
          coverage.uncertain ? "text-warning-foreground" : "text-muted-foreground"
        }`}
      >
        {coverage.uncertain && <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />}
        <span>
          {count(reply.results.length, "page")} across {count(siteCount, "site")} · {coverage.indexers}
        </span>
        {secondaryNotes.length > 0 && (
          <span className="text-[11px]">· {secondaryNotes.join(" · ")}</span>
        )}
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
                onClick={() => onOpenUrl(hit.url)}
                className="flex w-full flex-col gap-1 px-5 py-3.5 text-left transition-colors hover:bg-accent/60 focus-visible:bg-accent/60"
              >
                <span className="text-sm font-medium text-foreground wrap-anywhere">
                  {hit.title || hit.url}
                </span>
                <span className="flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground">
                  <span className="font-mono wrap-anywhere">{hit.url}</span>
                  <span aria-hidden="true">·</span>
                  <span className="uppercase">{hit.format}</span>
                  <span aria-hidden="true">·</span>
                  <span>{count(hit.captures, "capture")}</span>
                  <span aria-hidden="true">·</span>
                  <Timestamp value={hit.observedAt} short />
                </span>
                {hit.snippet && (
                  <p className="line-clamp-2 text-xs text-muted-foreground wrap-anywhere">
                    {hit.snippet}
                  </p>
                )}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
