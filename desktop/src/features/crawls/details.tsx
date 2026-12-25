import { keepPreviousData, useMutation, useQuery } from "@tanstack/react-query";
import { Compass, Download, SquareTerminal } from "lucide-react";
import { useState } from "react";
import { openNewCrawl, useOpenQuery } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { InspectorSection } from "@/components/layout/screen";
import { StateLabel, type Tone } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { control, type Scope } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { formatNumber } from "@/lib/text";
import { CapturesGraph } from "./activity";
import { CaptureList } from "./capture-list";
import { captureColumns, type CaptureFilters, capturesSql, median } from "./captures";
import { type Crawl, type Status, duration, crawlLabel } from "./history";
import { activityQuery, previewQuery } from "./queries";

const tones: Record<Status, Tone> = {
  collecting: "info", waiting: "warning", gone: "warning", limit_reached: "success", finished: "success",
};

export function CrawlStatus({ crawl }: { crawl: Crawl }) {
  return <StateLabel tone={tones[crawl.state]}>{crawlLabel(crawl)}</StateLabel>;
}

export function collectedCount(crawl: Crawl) {
  return formatNumber(crawl.captures) + (crawl.last_known ? " (last known)" : "");
}

export function readyCount(crawl: Crawl) {
  return formatNumber(crawl.ready_captures) + (crawl.ready_last_known ? " (last known)" : "");
}

function Figure({ value, label }: { value: number | null; label: string }) {
  return (
    <div>
      <div className="type-telemetry text-[17px] leading-tight font-semibold text-foreground">{value === null ? "—" : formatNumber(value)}</div>
      <div className="text-[11px] text-muted-foreground">{label}</div>
    </div>
  );
}

const nearLimit = 0.9;

type Props = { crawl: Crawl; scope: Scope; now: number };

export function CrawlDetails({ crawl, scope, now }: Props) {
  const { pattern, from, limit } = crawl;
  const research = useOptionalResearch();
  const openQuery = useOpenQuery("/crawls", scope);
  const [filters, filter] = useState<CaptureFilters>({ flagged: false, url: "" });
  const activity = useQuery({ ...activityQuery(scope, crawl), placeholderData: keepPreviousData });
  const preview = useQuery({ ...previewQuery(scope, crawl, filters), placeholderData: keepPreviousData });
  const sql = capturesSql(crawl, filters);
  const save = useMutation({
    networkMode: "always",
    mutationFn: async () => {
      const { rows } = await control.sql(capturesSql(crawl, filters, "all")!, undefined, scope);
      await exportCsv(`owc-crawl-${crawl.id.replace(/[^a-z0-9._-]+/gi, "-")}.csv`, toCsv(captureColumns, rows));
    },
  });
  const live = !crawl.ended;
  const data = activity.data?.value;
  const time = duration(crawl, now);
  const failed = crawl.flagged;
  const error = activity.error ?? preview.error;
  const unread = !!error && !(live && data && preview.data);
  return (
    <>
      <InspectorSection>
        <p className="type-telemetry text-[12.5px] leading-snug font-medium text-foreground wrap-anywhere select-text">{pattern}</p>
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          <CrawlStatus crawl={crawl} />
          {time !== "—" && <span className="text-muted-foreground tabular-nums">· {time}</span>}
        </div>
        <div className="grid grid-cols-2 gap-2 pt-1">
          <Figure value={crawl.captures} label={crawl.last_known ? "collected (last known)" : "collected"} />
          <Figure value={crawl.ready_captures} label={crawl.ready_last_known ? "ready to query (last known)" : "ready to query"} />
          <Figure value={data?.peers.length ?? null} label={data?.peers.length === 1 ? "peer" : "peers"} />
          {data && data.peers.length > 1 && <Figure value={median(data.peers)} label="median per peer" />}
        </div>
        {(failed > 0 || filters.flagged) && (
          <Button size="xs" variant={filters.flagged ? "secondary" : "link"} className={filters.flagged ? "" : "px-0"}
            aria-pressed={filters.flagged} onClick={() => filter({ ...filters, flagged: !filters.flagged })}>
            {formatNumber(failed)} failed
          </Button>
        )}
        {crawl.places >= limit * nearLimit && (
          <p className="text-xs text-muted-foreground">{formatNumber(crawl.places)} of {formatNumber(limit)} page limit</p>
        )}
        {crawl.moved && <p className="text-xs wrap-anywhere">The starting page has moved to {crawl.moved}, outside the pattern. Start a crawl there for more.</p>}
        {crawl.lost && <p className="text-xs">The redirects from the starting page do not lead to a page.</p>}
        {sql && !unread && <CapturesGraph data={data} live={live} />}
        {unread && (
          <div role="alert" className="space-y-1.5 text-xs">
            <p className="text-destructive-foreground wrap-anywhere select-text">Couldn’t read the captures. {String(error)}</p>
            <Button size="xs" variant="outline" disabled={activity.isFetching || preview.isFetching} onClick={() => {
              if (activity.isError) void activity.refetch();
              if (preview.isError) void preview.refetch();
            }}>Try again</Button>
          </div>
        )}
        {!sql && <p className="text-xs text-muted-foreground">A saved pattern and start time are needed to look up captures.</p>}
        <div className="flex flex-wrap gap-2 pt-1">
          {research && (
            <Button size="xs" variant="outline" onClick={() => research.openBrowse(`pattern:${pattern}`)}><Compass />Browse</Button>
          )}
          {sql && <Button size="xs" variant="outline" onClick={() => openQuery(sql)}><SquareTerminal />Open in SQL</Button>}
          {sql && <Button size="xs" variant="outline" disabled={save.isPending || !preview.data?.value.length} onClick={() => save.mutate()}><Download />Export</Button>}
          {!live && <Button size="xs" variant="outline" onClick={() => openNewCrawl(scope, { pattern, limit, from })}>Crawl again</Button>}
        </div>
      </InspectorSection>
      {sql && <CaptureList pattern={pattern} filters={filters} filter={filter} captures={preview} />}
    </>
  );
}
