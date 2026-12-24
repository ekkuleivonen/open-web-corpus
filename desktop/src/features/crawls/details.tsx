import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Copy, Compass } from "lucide-react";
import { useState } from "react";
import { openNewCrawl } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { InspectorSection, PropertyList } from "@/components/layout/screen";
import { StateLabel, type Tone } from "@/components/state-dot";
import { CrawlTileMeter } from "@/components/tile-meters";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import { RecentLogs } from "@/features/peer/details";
import { inspection, members } from "@/features/peer/fleet";
import type { Member, PeerStatus, Scope, CrawlStatus } from "@/lib/control";
import { copyText } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { type Crawl, type Status, duration, statuses, timestamp } from "./history";
import { CaptureDetails } from "./capture-details";
import { PeerId } from "./display";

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

function RemoteLogs({ member }: { member: Member }) {
  const query = useQuery(inspection(member));
  if (query.isError) return <p role="alert" className="p-3 text-xs">Starter logs unavailable: {String(query.error)}</p>;
  if (query.isPending) return <p role="status" className="p-3 text-xs">Reading starter logs…</p>;
  return <RecentLogs logs={query.data.logs} />;
}

function Coverage({
  progress: p,
  peer,
  finished,
  onGrowNetwork,
}: {
  progress: CrawlStatus;
  peer: PeerStatus;
  finished: boolean;
  onGrowNetwork?: () => void;
}) {
  const isOnlyThisPeer = p.archivers === 1 && p.holders.length === 1 && p.holders[0]?.peer_id === peer.peerId;
  const copies = (count: number, holders: number) =>
    `${count} of ${holders}${count === 1 ? (holders === 1 ? (isOnlyThisPeer ? " · This peer only" : " · One holder") : " · Not durable yet") : ""}`;
  const endNoteDurable = !finished || p.end_note_copies >= 2;
  const durableSummary = p.partial
    ? "Partial"
    : p.archivers <= 1
      ? isOnlyThisPeer
        ? "This peer only"
        : "One archiver"
      : p.archive_copies >= 2 && p.crawl_copies >= 2 && endNoteDurable
        ? "Durable"
        : "Not durable yet";
  return (
    <InspectorSection>
      <details open={durableSummary !== "Durable"} className="space-y-2.5">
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
        {p.partial && <p className="text-xs text-warning-foreground">Partial coverage. Counts reflect only the replies received for this site.</p>}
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

type Props = { crawl: Crawl; scope: Scope; peer: PeerStatus; now: number; stale: boolean };

export function CrawlDetails({ crawl, scope, peer, now, stale }: Props) {
  const { pattern, from, limit, starter, progress } = crawl;
  const research = useOptionalResearch();
  const [logs, showLogs] = useState(false);
  const remote = starter && starter !== peer.peerId && members(peer).includes(starter);
  return (
    <>
      <InspectorSection>
        {pattern && <p className="type-telemetry text-[12.5px] leading-snug font-medium text-foreground wrap-anywhere select-text">{pattern}</p>}
        <button className="type-telemetry text-left text-[11px] text-muted-foreground break-all transition-colors hover:text-foreground hover:underline" title="Copy crawl key" onClick={() => copyText(crawl.id)}>
          {crawl.id} <Copy className="inline size-3" />
        </button>
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <CrawlStatus crawl={crawl} />
          {crawl.updated && <span className="text-muted-foreground"><Timestamp value={timestamp(crawl.updated)} now={now} /></span>}
        </div>
        {stale && <p className="text-xs text-warning-foreground">Showing the last fleet crawl list.</p>}
        <div className="grid grid-cols-3 gap-2 rounded-lg border border-border/60 bg-background/50 px-3 py-2.5 wrap-anywhere">
          {[["Saved", savedCount(crawl)], ["Indexed", indexedCount(crawl)], ["Limit", limit === null ? "—" : formatNumber(limit)]].map(([label, value]) => (
            <div key={label} className="space-y-0.5">
              <div className="type-label">{label}</div>
              <div className="type-telemetry text-[15px] font-semibold text-foreground">{value}</div>
            </div>
          ))}
        </div>
        {crawl.saved !== null && crawl.indexed !== null && (
          <CrawlTileMeter
            indexed={crawl.indexed}
            awaiting={progress?.awaiting_indexing ?? 0}
            captured={crawl.saved}
            places={progress?.places}
            limit={limit}
            active={crawl.status === "StillCollecting"}
            tiles={40}
            size="sm"
          />
        )}
        {crawl.saved !== null && progress && progress.redirects + progress.flagged > 0 && <p className="type-telemetry text-[11px] text-muted-foreground">{count(progress.redirects, "redirect")} · {formatNumber(progress.flagged)} flagged</p>}
        {progress?.moved && <p className="text-xs wrap-anywhere">The starting page has moved to {progress.moved}, outside the pattern. Start a crawl there for more.</p>}
        {progress?.lost && <p className="text-xs">The redirects from the starting page do not lead to a page.</p>}
        {crawl.indexed !== null && progress && <p className="type-telemetry text-[11px] text-muted-foreground">{formatNumber(progress.awaiting_indexing)} awaiting indexing</p>}
        <div className="flex flex-wrap gap-2">
          {research && pattern && (
            <Button size="xs" onClick={() => research.openBrowse(`pattern:${pattern}`)}>
              <Compass />
              Browse pattern
            </Button>
          )}
          {pattern && <Button size="xs" variant="outline" onClick={() => openNewCrawl(scope, { pattern, limit, from })}>Crawl again</Button>}
          {starter === peer.peerId && <Button size="xs" variant="outline" asChild><Link to="/logs">Starter logs</Link></Button>}
          {remote && <Button size="xs" variant="outline" aria-expanded={logs} onClick={() => showLogs(!logs)}>Starter logs</Button>}
        </div>
        {starter && starter !== peer.peerId && !remote && <p className="text-xs">Starter logs unavailable outside your current fleet.</p>}
      </InspectorSection>
      {logs && remote && <RemoteLogs member={{ ...scope, peerId: starter, fleetId: peer.fleetId }} />}
      <CaptureDetails scope={scope} crawl={crawl} fleet={peer.fleetId}>
        <InspectorSection title="Progress">
          <PropertyList rows={[
            ["Start from", from ?? "Unknown"],
            ["Last update", crawl.updated ? <Timestamp value={timestamp(crawl.updated)} /> : "Unknown"],
            ["Started", crawl.began ? <Timestamp value={timestamp(crawl.began)} /> : "Unknown"],
            ["Finished", crawl.ended ? <Timestamp value={timestamp(crawl.ended)} /> : "Not confirmed"],
            ["Duration", duration(crawl, now)],
            ["Starter", starter ? <PeerId peer={starter} yours={remote || starter === peer.peerId} /> : "Unknown"],
          ]} />
        </InspectorSection>
        {progress && (
          <Coverage
            progress={progress}
            peer={peer}
            finished={crawl.ended !== null}
            onGrowNetwork={research ? () => research.openOperational("network") : undefined}
          />
        )}
      </CaptureDetails>
    </>
  );
}
