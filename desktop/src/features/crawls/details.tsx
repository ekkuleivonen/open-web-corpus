import { keepPreviousData, useMutation, useQuery } from "@tanstack/react-query";
import { Compass, Copy, Download, SquareTerminal } from "lucide-react";
import { useState } from "react";
import { openNewCrawl, useOpenQuery } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { InspectorSection, PropertyList } from "@/components/layout/screen";
import { StateLabel, type Tone } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { control, type PeerStatus, type Scope, type CrawlStatus } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { copyText, exportCsv } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { CapturesGraph } from "./activity";
import { CaptureList } from "./capture-list";
import { captureColumns, type CaptureFilters, capturesSql, median } from "./captures";
import { type Crawl, type Status, duration, statuses } from "./history";
import { PeerId } from "./display";
import { activityQuery, previewQuery } from "./queries";

const tones: Record<Status, Tone> = {
  StillCollecting: "info", LimitReached: "success", Finished: "success",
  Unknown: "warning", Unavailable: "error", Pending: "idle",
};

export function CrawlStatus({ crawl }: { crawl: Crawl }) {
  const { status, progress } = crawl;
  return <StateLabel tone={tones[status]}>{statuses[status] + (progress?.partial ? " · Partial" : "")}</StateLabel>;
}

export function savedCount(crawl: Crawl) {
  if (crawl.saved !== null) return formatNumber(crawl.saved);
  return crawl.progress && crawl.status !== "Unknown" ? "Progress unknown" : "—";
}

export function indexedCount(crawl: Crawl) {
  if (crawl.indexed !== null) return formatNumber(crawl.indexed);
  return crawl.saved !== null ? "Indexing unknown" : "—";
}

function Coverage({
  progress: p,
  peer,
  onGrowNetwork,
}: {
  progress: CrawlStatus;
  peer: PeerStatus;
  onGrowNetwork?: () => void;
}) {
  const isOnlyThisPeer = p.archivers === 1 && p.holders.length === 1 && p.holders[0]?.peer_id === peer.peerId;
  const copies = (count: number, holders: number) =>
    `${count} of ${holders}${count === 1 ? (holders === 1 ? (isOnlyThisPeer ? " · This peer only" : " · One holder") : " · Not durable yet") : ""}`;
  const durableSummary = p.partial
    ? "Partial"
    : p.archivers <= 1
      ? isOnlyThisPeer
        ? "This peer only"
        : "One archiver"
      : p.archive_copies >= 2 && p.crawl_copies >= 2 && p.end_note_copies >= 2
        ? null
        : "Not durable yet";
  if (!durableSummary) return null;
  return (
    <InspectorSection>
      <details className="space-y-2.5">
        <summary className="flex cursor-default items-center justify-between gap-2 text-xs font-medium">
          <span>Holder coverage</span>
          <span className="text-[11px] font-normal text-muted-foreground">{durableSummary}</span>
        </summary>
        {!peer.solo && peer.boardPeers <= 1 && onGrowNetwork && (
          <div className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-background px-2.5 py-2 text-xs">
            <span className="text-muted-foreground">Stored on this computer only.</span>
            <button
              type="button"
              onClick={onGrowNetwork}
              className="shrink-0 font-medium text-info-foreground hover:underline"
            >
              Add a peer for backups →
            </button>
          </div>
        )}
        <PropertyList rows={[
          ["Crawl copies", copies(p.crawl_copies, p.dispatchers)],
          ["End note copies", copies(p.end_note_copies, p.dispatchers)],
          ["Dispatcher replies", `${p.dispatch_answered} of ${p.dispatchers}`],
          ["Archive copies", p.archive_answered ? copies(p.archive_copies, p.archivers) : "Unknown"],
          ["Fleets with a copy", p.archive_answered ? `${p.archive_fleets}` : "Unknown"],
          ["Archiver replies", `${p.archive_answered} of ${p.archivers}`],
          ["Indexer replies", `${p.index_answered} of ${p.indexers}`],
        ]} />
        {!!p.holders.length && <table className="type-telemetry w-full text-right text-[11px]">
          <thead>
            <tr className="font-mono text-[10px] tracking-[0.07em] uppercase text-muted-foreground">
              <th className="pb-1.5 text-left font-medium">Peer</th>
              <th className="pb-1.5 font-medium">Job</th>
              <th className="pb-1.5 font-medium">Ready</th>
              <th className="pb-1.5 font-medium">Archived</th>
            </tr>
          </thead>
          <tbody>{p.holders.map((holder) => (
            <tr key={holder.peer_id} className="border-t">
              <td className="py-1.5 text-left"><PeerId peer={holder.peer_id} yours={peer.fleetIds[holder.peer_id] === peer.fleetId} /></td>
              <td className="text-muted-foreground">{holder.job}</td>
              <td>{holder.job === "Archiver" ? "—" : formatNumber(holder.ready)}</td>
              <td>{holder.job === "Indexer" ? "—" : formatNumber(holder.archived)}</td>
            </tr>
          ))}</tbody>
        </table>}
        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          <details className="min-w-0 flex-1 text-xs wrap-anywhere select-text"><summary>Raw status</summary>{p.text}</details>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => copyText(JSON.stringify(p, null, 2))}
            className="text-muted-foreground hover:text-foreground"
          >
            <Copy />
            Copy JSON
          </Button>
        </div>
      </details>
    </InspectorSection>
  );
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

type Props = { crawl: Crawl; scope: Scope; peer: PeerStatus; now: number };

export function CrawlDetails({ crawl, scope, peer, now }: Props) {
  const { pattern, from, limit, progress, status } = crawl;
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
  const live = status === "StillCollecting";
  const finished = status === "Finished" || status === "LimitReached";
  const data = activity.data?.value;
  const captures = crawl.saved ?? data?.total ?? null;
  const time = duration(crawl, now);
  const failed = crawl.saved === null ? 0 : progress?.flagged ?? 0;
  const missing = finished && crawl.indexed !== null ? progress?.awaiting_indexing ?? 0 : 0;
  const error = activity.error ?? preview.error;
  const unread = !!error && !(live && data && preview.data);
  return (
    <>
      <InspectorSection>
        <p className="type-telemetry text-[12.5px] leading-snug font-medium text-foreground wrap-anywhere select-text">{pattern ?? crawl.id}</p>
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          <CrawlStatus crawl={crawl} />
          {time !== "—" && <span className="text-muted-foreground tabular-nums">· {time}</span>}
        </div>
        <div className="grid grid-cols-3 gap-2 pt-1">
          <Figure value={captures} label={captures === 1 ? "capture" : "captures"} />
          <Figure value={data?.peers.length ?? null} label={data?.peers.length === 1 ? "peer" : "peers"} />
          {data && data.peers.length > 1 && <Figure value={median(data.peers)} label="median per peer" />}
        </div>
        {(failed > 0 || filters.flagged) && (
          <Button size="xs" variant={filters.flagged ? "secondary" : "link"} className={filters.flagged ? "" : "px-0"}
            aria-pressed={filters.flagged} onClick={() => filter({ ...filters, flagged: !filters.flagged })}>
            {formatNumber(failed)} failed
          </Button>
        )}
        {crawl.saved !== null && limit !== null && progress && progress.places >= limit * nearLimit && (
          <p className="text-xs text-muted-foreground">{formatNumber(progress.places)} of {formatNumber(limit)} page limit</p>
        )}
        {missing > 0 && <p className="text-xs text-muted-foreground">{count(missing, "capture")} not searchable yet</p>}
        {progress?.moved && <p className="text-xs wrap-anywhere">The starting page has moved to {progress.moved}, outside the pattern. Start a crawl there for more.</p>}
        {progress?.lost && <p className="text-xs">The redirects from the starting page do not lead to a page.</p>}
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
          {research && pattern && (
            <Button size="xs" variant="outline" onClick={() => research.openBrowse(`pattern:${pattern}`)}><Compass />Browse</Button>
          )}
          {sql && <Button size="xs" variant="outline" onClick={() => openQuery(sql)}><SquareTerminal />Open in SQL</Button>}
          {sql && <Button size="xs" variant="outline" disabled={save.isPending || !preview.data?.value.length} onClick={() => save.mutate()}><Download />Export</Button>}
          {finished && pattern && <Button size="xs" variant="outline" onClick={() => openNewCrawl(scope, { pattern, limit, from })}>Crawl again</Button>}
        </div>
      </InspectorSection>
      {finished && progress && !peer.solo && (
        <Coverage progress={progress} peer={peer} onGrowNetwork={research ? () => research.openOperational("network") : undefined} />
      )}
      {sql && pattern && <CaptureList pattern={pattern} filters={filters} filter={filter} captures={preview} />}
    </>
  );
}
