import { useQuery } from "@tanstack/react-query";
import { Compass, SquareTerminal } from "lucide-react";
import { type ReactNode, useState } from "react";
import { useOpenQuery } from "@/app/session";
import { useOptionalTabs } from "@/app/tabs";
import { InspectorSection } from "@/components/layout/screen";
import { Button, RefreshButton } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { Scope } from "@/lib/control";
import { formatNumber } from "@/lib/text";
import { CrawlActivity } from "./activity";
import { Timestamp } from "@/components/timestamp";
import type { Crawl } from "./history";
import { activityQuery, previewQuery } from "./queries";
import { outcomes, previewSize, type CaptureFilters, type Outcome, capturesSql } from "./captures";

const outcomeLabels: Record<Outcome, string> = {
  "No response": "No response",
  "1xx": "Info (1xx)",
  "2xx": "OK (2xx)",
  "3xx": "Redirect (3xx)",
  "4xx": "Client (4xx)",
  "5xx": "Server (5xx)",
  Other: "Other",
};

export function CaptureDetails({ scope, crawl, fleet, children }: { scope: Scope; crawl: Crawl; fleet: string; children: ReactNode }) {
  const [filters, setFilters] = useState<CaptureFilters>({ outcome: "", flagged: false });
  const [urlFilter, setUrlFilter] = useState("");
  const tabs = useOptionalTabs();
  const groups = useQuery(activityQuery(scope, crawl));
  const preview = useQuery(previewQuery(scope, crawl, filters));
  const data = groups.data?.value;
  const sameCoverage = groups.isSuccess && preview.isSuccess && groups.data.coverage === preview.data.coverage
    && groups.data.uncertain === preview.data.uncertain;
  const openQuery = useOpenQuery("/crawls", scope);
  const sql = capturesSql(crawl, filters);
  const queryFilter = urlFilter.trim().toLowerCase();
  const filteredPreview = preview.data?.value
    ? queryFilter
      ? preview.data.value.filter(([, url]) => String(url).toLowerCase().includes(queryFilter))
      : preview.data.value
    : [];
  if (!sql) return <>{children}<InspectorSection title="Captures">
    <p className="text-xs">A saved pattern and start time are needed to look up captures.</p>
  </InspectorSection></>;
  return (
    <>
      <InspectorSection>
        <div className="flex flex-wrap items-center justify-between gap-1">
          <h3 className="text-xs font-medium">Activity</h3>
          <RefreshButton busy={groups.isFetching || preview.isFetching} onClick={() => {
            void groups.refetch();
            void preview.refetch();
          }}>Refresh captures</RefreshButton>
        </div>
        <p className="text-[11px] text-muted-foreground wrap-anywhere">
          Matches on {crawl.site} from the start{crawl.ended ? " through the end note" : " with no confirmed end"}. Overlapping crawls can share captures. Other sites aren’t counted.
        </p>
        {data && groups.isStale && !groups.isError && <p className="text-xs text-warning-foreground">Progress has changed since this activity was read.</p>}
        {groups.isPending && <p className="text-xs">Reading activity…</p>}
        {groups.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere select-text">
          Activity unavailable: {String(groups.error)}{data && " Showing the last result."}
        </p>}
        {data && <>
          <p className={`text-[11px] ${groups.data?.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
            {data.buckets.length ? "Indexed captures by fetch time." : "No indexed captures in this result."} {groups.data?.coverage}
          </p>
          {crawl.saved !== null && data.total.captures !== crawl.saved && <p className="text-xs text-warning-foreground">Capture coverage differs from saved progress. These results may be incomplete.</p>}
          {data.buckets.length > 0 && <CrawlActivity data={data} fleet={fleet} />}
        </>}
      </InspectorSection>
      {children}
      <InspectorSection title="Captures">
        <div role="group" aria-label="HTTP outcome" className="grid grid-cols-2 gap-2 text-[11px]">
          {(["", ...outcomes] as const).map((outcome, i) => (
            <button key={outcome} aria-pressed={filters.outcome === outcome}
              className="flex flex-wrap items-center justify-between gap-1 rounded-md border px-2 py-1 text-left hover:bg-accent aria-pressed:border-input aria-pressed:bg-selected"
              onClick={() => setFilters({ ...filters, outcome })}>
              {outcome ? outcomeLabels[outcome] : "All outcomes"}
              {data && <span className="ml-auto font-mono">{formatNumber(i ? data.counts[i - 1] : data.total.captures)}</span>}
            </button>
          ))}
        </div>
        <label className="flex items-center gap-2 text-xs">
          <input type="checkbox" checked={filters.flagged} onChange={(event) => setFilters({ ...filters, flagged: event.target.checked })} />
          Flagged only{data && ` · ${formatNumber(data.flagged)} across all outcomes`}
        </label>
        <div className="flex gap-2">
          {tabs && crawl.pattern && (
            <Button
              className="flex-1"
              size="sm"
              variant="outline"
              onClick={() => tabs.openBrowseTab(`pattern:${crawl.pattern}`)}
            >
              <Compass />
              Browse
            </Button>
          )}
          <Button className="flex-1" size="sm" variant="outline" onClick={() => openQuery(sql)}><SquareTerminal />Open in SQL</Button>
        </div>
        {preview.data && preview.data.value.length > 0 && (
          <Input
            type="search"
            aria-label="Filter previewed URLs"
            placeholder="Filter previewed URLs…"
            value={urlFilter}
            onChange={(event) => setUrlFilter(event.target.value)}
            className="h-7 text-xs"
          />
        )}
        <p className={`text-[11px] ${preview.data?.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
          Latest {previewSize} matching captures. {!sameCoverage && preview.data?.coverage}
        </p>
        {preview.isPending && <p className="text-xs">Reading captures…</p>}
        {preview.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere select-text">
          Preview unavailable: {String(preview.error)}{preview.data && " Showing the last result."}
        </p>}
        {preview.data && filteredPreview.length === 0 && (
          <p className="text-xs">
            {queryFilter
              ? "No previewed URLs match this filter."
              : preview.data.uncertain
                ? "Check indexing before ruling out matching captures."
                : "No matching captures in this result."}
          </p>
        )}
        {filteredPreview.map(([time, url, status, flags], i) => (
          <div key={i} className="space-y-1 border-t pt-2 text-xs select-text">
            <div className="flex flex-wrap items-baseline justify-between gap-1">
              <span className="font-mono font-medium">{status ?? "No response"}</span>
              <span className="text-[11px] text-muted-foreground"><Timestamp value={String(time)} /></span>
            </div>
            {tabs ? (
              <button
                type="button"
                onClick={() => tabs.openBrowseTab(String(url), { autoFetch: false })}
                className="block w-full text-left font-mono wrap-anywhere text-foreground hover:text-primary hover:underline"
              >
                {url}
              </button>
            ) : (
              <p className="font-mono wrap-anywhere">{url}</p>
            )}
            {flags !== "[]" && <p className="text-warning-foreground">{String(flags)}</p>}
          </div>
        ))}
      </InspectorSection>
    </>
  );
}
