import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { SquareTerminal } from "lucide-react";
import { useState } from "react";
import { openQuery } from "@/app/session";
import { clearQuery, queryRun } from "@/features/query/run";
import { InspectorSection } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import type { Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";
import type { Crawl } from "./history";
import { activityQuery, previewQuery } from "./queries";
import { type activity, outcomes, previewSize, type CaptureFilters, capturesSql } from "./captures";

type Activity = ReturnType<typeof activity>;

function Chart({ label, values, selected, select }: {
  label: string; values: number[]; selected: number; select: (index: number) => void;
}) {
  const peak = Math.max(...values);
  return (
    <div>
      <div className="flex justify-between text-[11px] text-muted-foreground"><span>{label}</span><span>Peak {formatNumber(peak)}</span></div>
      <div className="relative flex h-9 items-end border-b" onPointerMove={(event) => {
        const bounds = event.currentTarget.getBoundingClientRect();
        select(Math.max(0, Math.min(values.length - 1, Math.floor(values.length * (event.clientX - bounds.left) / bounds.width))));
      }}>
        {values.map((value, i) => (
          <span key={i} className="flex h-full flex-1 items-end aria-current:bg-info/20" aria-current={selected === i}>
            <span className={selected === i ? "w-full bg-info" : "w-full bg-info/55"} style={{ height: `${value / peak * 100}%` }} />
          </span>
        ))}
        <input className="absolute inset-0 h-full w-full opacity-0 focus-visible:opacity-100" type="range" aria-label={`${label} interval`}
          min={0} max={values.length - 1} value={selected} onChange={(event) => select(Number(event.target.value))} />
      </div>
    </div>
  );
}

function ActivityCharts({ data, fleet }: { data: Activity; fleet: string }) {
  const [interval, setIntervalIndex] = useState<number | null>(null);
  const { buckets, total, first, width } = data;
  const selected = Math.min(interval ?? buckets.length - 1, buckets.length - 1);
  const bucket = buckets[selected];
  const start = first + selected * width;
  const peers = [...total.peers.values()].sort((a, b) => b.captures - a.captures || a.peer.localeCompare(b.peer));
  const [page, setPage] = useState(0);
  const offset = Math.min(page, Math.floor((peers.length - 1) / 8)) * 8;
  return (
    <>
      <Chart label="Captures" values={buckets.map((b) => b.captures)} selected={selected} select={setIntervalIndex} />
      <Chart label="Fetching peers" values={buckets.map((b) => b.peers.size)} selected={selected} select={setIntervalIndex} />
      <div className="text-[11px] tabular-nums">
        <div>{new Date(start).toISOString()} · {width >= 1000 ? `${formatNumber(width / 1000)} s` : `${width} ms`}</div>
        <div>{count(bucket.captures, "capture")} · {count(bucket.peers.size, "fetching peer")} in this interval</div>
      </div>
      <h4 className="pt-1 text-xs font-medium">Participation · {count(peers.length, "fetching peer")}</h4>
      <table className="w-full text-right text-[11px] tabular-nums">
        <thead className="text-muted-foreground"><tr><th className="text-left font-normal">Fetcher</th><th className="font-normal">Interval</th><th className="font-normal">Total</th></tr></thead>
        <tbody>
          {peers.slice(offset, offset + 8).map((row) => (
            <tr key={row.peer} className="border-t">
              <td className="py-1 text-left" title={`${row.peer} · ${row.fleet}`}>
                <span className="font-mono select-text">{row.peer.slice(0, 10)}…</span>
                <div className="text-muted-foreground">{row.fleet === fleet ? "My fleet" : "Other fleet"}</div>
              </td>
              <td>{formatNumber(bucket.peers.get(row.peer)?.captures ?? 0)}</td>
              <td>{formatNumber(row.captures)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {peers.length > 8 && <div className="flex gap-1">
        <Button size="xs" variant="outline" disabled={!offset} onClick={() => setPage(offset / 8 - 1)}>Previous peers</Button>
        <Button size="xs" variant="outline" disabled={offset + 8 >= peers.length} onClick={() => setPage(offset / 8 + 1)}>Next peers</Button>
      </div>}
    </>
  );
}

export function CaptureDetails({ scope, crawl, fleet }: { scope: Scope; crawl: Crawl; fleet: string }) {
  const [filters, setFilters] = useState<CaptureFilters>({ outcome: "", flagged: false });
  const groups = useQuery(activityQuery(scope, crawl));
  const preview = useQuery(previewQuery(scope, crawl, filters));
  const data = groups.data?.value;
  const navigate = useNavigate();
  function edit() {
    if (queryRun.get().status !== "running") clearQuery();
    openQuery(capturesSql(crawl.id, filters));
    void navigate({ to: "/" });
  }
  return (
    <>
      <InspectorSection title="Activity">
        <p className="text-[11px] text-muted-foreground">Indexed fetch times, not online peers. Select an interval to compare contributions.</p>
        <Button size="xs" variant="outline" disabled={groups.isFetching || preview.isFetching} onClick={() => {
          void groups.refetch();
          void preview.refetch();
        }}>Refresh captures</Button>
        {data && groups.isStale && !groups.isError && <p className="text-xs text-warning-foreground">Progress has changed since this activity was read.</p>}
        {groups.isPending && <p className="text-xs">Reading activity…</p>}
        {groups.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere select-text">
          Activity unavailable: {String(groups.error)}{data && " Showing the last result."}
        </p>}
        {data && <>
          <p className="text-[11px] text-muted-foreground">{count(data.total.captures, "indexed capture")} in this crawl. {groups.data?.coverage}</p>
          {data.total.captures !== crawl.saved && <p className="text-xs text-warning-foreground">Capture coverage differs from saved progress. These results may be incomplete.</p>}
          {data.buckets.length > 0 && <ActivityCharts data={data} fleet={fleet} />}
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
              <span className="text-[10px] text-muted-foreground">{time}</span>
            </div>
            <p className="font-mono wrap-anywhere">{url}</p>
            {flags !== "[]" && <p className="text-warning-foreground">{String(flags)}</p>}
          </div>
        ))}
      </InspectorSection>
    </>
  );
}
