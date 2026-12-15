import { Link } from "@tanstack/react-router";
import { Copy } from "lucide-react";
import { newCrawlSheet } from "@/app/session";
import { InspectorSection, PropertyList } from "@/components/layout/screen";
import { StateLabel, type Tone } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import type { PeerStatus, Scope } from "@/lib/control";
import { copyText } from "@/lib/native";
import { formatNumber } from "@/lib/text";
import type { Crawl, Status } from "./history";
import { CaptureDetails } from "./capture-details";

const phases: Record<Status, [Tone, string]> = {
  crawling: ["info", "Following matching links. The capture limit is a ceiling, not a target."],
  archiving: ["info", "Waiting for confirmation that captures were saved."],
  indexing: ["info", "Waiting for indexing outcomes, including any recorded parse errors."],
  completed: ["success", "All saved captures have indexing outcomes. This does not guarantee successful responses, access or backups."],
  failed: ["error", "The crawl failed. The counts show the progress confirmed before it stopped."],
  cancelled: ["idle", "The crawl was cancelled. Confirmed captures are not discarded."],
};

export function CrawlStatus({ status }: { status: Status }) {
  return <StateLabel tone={phases[status][0]}>{status}</StateLabel>;
}

export function duration(crawl: Crawl, now: number) {
  const seconds = Math.max(0, Math.floor(((crawl.finished ? Date.parse(crawl.finished) : now) - Date.parse(crawl.started)) / 1000));
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  return `${Math.floor(seconds / 3600)}h ${Math.floor(seconds / 60) % 60}m`;
}

const relative = new Intl.RelativeTimeFormat("en-GB", { style: "short" });
export function relativeTime(time: string, now: number) {
  const seconds = (Date.parse(time) - now) / 1000;
  if (Math.abs(seconds) < 5) return "just now";
  if (Math.abs(seconds) < 60) return relative.format(Math.trunc(seconds), "second");
  if (Math.abs(seconds) < 3600) return relative.format(Math.trunc(seconds / 60), "minute");
  if (Math.abs(seconds) < 86400) return relative.format(Math.trunc(seconds / 3600), "hour");
  return relative.format(Math.trunc(seconds / 86400), "day");
}

type Props = { crawl: Crawl; scope: Scope; peer: PeerStatus; now: number; stale: boolean };

export function CrawlDetails({ crawl, scope, peer, now, stale }: Props) {
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs font-medium wrap-anywhere select-text">{crawl.pattern}</p>
        <div className="flex items-center justify-between gap-2 text-xs">
          <CrawlStatus status={crawl.status} />
          <span className="text-muted-foreground" title={crawl.updated}>{relativeTime(crawl.updated, now)}</span>
        </div>
        {stale && <p className="text-xs text-warning-foreground">Showing an earlier summary for this selection.</p>}
        <p className="text-xs text-muted-foreground">{phases[crawl.status][1]}</p>
        <div className="grid grid-cols-3 gap-1 py-1">
          {([ ["Saved", crawl.saved], ["Indexed", crawl.indexed], ["Limit", crawl.limit] ] as const).map(([label, value]) => (
            <div key={label}>
              <div className="text-[11px] text-muted-foreground">{label}</div>
              <div className="font-mono text-sm tabular-nums">{formatNumber(value)}</div>
            </div>
          ))}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button size="xs" variant="outline" onClick={() => newCrawlSheet.set({ pattern: crawl.pattern, limit: crawl.limit, from: null })}>Crawl again</Button>
          {peer.peerId === crawl.peer && <Button size="xs" variant="ghost" asChild><Link to="/logs">Starter logs</Link></Button>}
        </div>
      </InspectorSection>
      <InspectorSection title="Progress">
        <PropertyList rows={[
          ["Last update", crawl.updated],
          ["Started", crawl.started],
          ["Finished", crawl.finished ?? "Not confirmed"],
          ["Duration", duration(crawl, now)],
          ["Starter", <button className="text-left hover:underline" title={`Copy peer ID: ${crawl.peer}`} onClick={() => copyText(crawl.peer)}>
            {crawl.peer === peer.peerId ? "This peer" : `${crawl.peer.slice(0, 12)}…`} · {crawl.fleet === peer.fleetId ? "My fleet" : "Other fleet"}
          </button>],
          ["Crawl ID", <button className="text-left break-all hover:underline" title="Copy crawl ID" onClick={() => copyText(crawl.id)}>{crawl.id} <Copy className="inline size-3" /></button>],
        ]} />
        {!crawl.finished && <p className="text-[11px] text-muted-foreground">Last update is confirmed progress, not a heartbeat. Duration is time since the start.</p>}
      </InspectorSection>
      {crawl.saved === 0 && !crawl.finished ? (
        <InspectorSection title="Captures">No saved captures confirmed yet.</InspectorSection>
      ) : <CaptureDetails scope={scope} crawl={crawl} fleet={peer.fleetId} />}
    </>
  );
}
