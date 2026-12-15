import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { SquareTerminal } from "lucide-react";
import { useState } from "react";
import { openQuery } from "@/app/session";
import { clearQuery, queryRun } from "@/features/query/run";
import { InspectorSection } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import type { Scope } from "@/lib/control";
import { formatNumber } from "@/lib/text";
import { CrawlActivity } from "./activity";
import { Timestamp } from "./display";
import type { Crawl } from "./history";
import { activityQuery, previewQuery } from "./queries";
import { outcomes, previewSize, type CaptureFilters, capturesSql } from "./captures";

export function CaptureDetails({ scope, crawl, fleet }: { scope: Scope; crawl: Crawl; fleet: string }) {
  const [filters, setFilters] = useState<CaptureFilters>({ outcome: "", flagged: false });
  const groups = useQuery(activityQuery(scope, crawl));
  const preview = useQuery(previewQuery(scope, crawl, filters));
  const data = groups.data?.value;
  const navigate = useNavigate();
  function edit() {
    if (queryRun.get().status !== "running") clearQuery();
    openQuery(capturesSql(crawl.id, filters));
    void navigate({ to: "/query" });
  }
  return (
    <>
      <InspectorSection>
        <div className="flex flex-wrap items-center justify-between gap-1">
          <h3 className="text-xs font-medium">Activity</h3>
          <Button size="xs" variant="ghost" disabled={groups.isFetching || preview.isFetching} onClick={() => {
            void groups.refetch();
            void preview.refetch();
          }}>Refresh captures</Button>
        </div>
        {data && groups.isStale && !groups.isError && <p className="text-xs text-warning-foreground">Progress has changed since this activity was read.</p>}
        {groups.isPending && <p className="text-xs">Reading activity…</p>}
        {groups.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere select-text">
          Activity unavailable: {String(groups.error)}{data && " Showing the last result."}
        </p>}
        {data && <>
          <p className="text-[11px] text-muted-foreground">{data.buckets.length ? "Indexed captures by fetch time." : "No indexed captures in this result."} {groups.data?.coverage}</p>
          {data.total.captures !== crawl.saved && <p className="text-xs text-warning-foreground">Capture coverage differs from saved progress. These results may be incomplete.</p>}
          {data.buckets.length > 0 && <CrawlActivity data={data} fleet={fleet} />}
        </>}
      </InspectorSection>
      <InspectorSection title="Captures">
        <div role="group" aria-label="HTTP outcome" className="grid grid-cols-2 gap-1 text-[11px]">
          {(["", ...outcomes] as const).map((outcome, i) => (
            <button key={outcome} aria-pressed={filters.outcome === outcome}
              className="flex flex-wrap justify-between gap-1 rounded-md border px-2 py-1 hover:bg-muted aria-pressed:border-info aria-pressed:bg-info/10"
              onClick={() => setFilters({ ...filters, outcome })}>
              {outcome || "All outcomes"}
              {data && <span className="tabular-nums">{formatNumber(i ? data.counts[i - 1] : data.total.captures)}</span>}
            </button>
          ))}
        </div>
        <label className="flex items-center gap-2 text-xs">
          <input type="checkbox" checked={filters.flagged} onChange={(event) => setFilters({ ...filters, flagged: event.target.checked })} />
          Flagged only{data && ` · ${formatNumber(data.flagged)} across all outcomes`}
        </label>
        <Button className="w-full" size="sm" variant="outline" onClick={edit}><SquareTerminal />Open in SQL</Button>
        <p className="text-[11px] text-muted-foreground">Latest {previewSize} matching captures. {preview.data?.coverage}</p>
        {preview.isPending && <p className="text-xs">Reading captures…</p>}
        {preview.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere select-text">
          Preview unavailable: {String(preview.error)}{preview.data && " Showing the last result."}
        </p>}
        {preview.data?.value.length === 0 && <p className="text-xs">No matching captures in this result.</p>}
        {preview.data?.value.map(([time, url, status, flags], i) => (
          <div key={i} className="space-y-1 border-t pt-2 text-xs select-text">
            <div className="flex flex-wrap items-baseline justify-between gap-1">
              <span className="font-mono font-medium">{status ?? "No response"}</span>
              <span className="text-[11px] text-muted-foreground"><Timestamp value={String(time)} /></span>
            </div>
            <p className="font-mono wrap-anywhere">{url}</p>
            {flags !== "[]" && <p className="text-warning-foreground">{String(flags)}</p>}
          </div>
        ))}
      </InspectorSection>
    </>
  );
}
