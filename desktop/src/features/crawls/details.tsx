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
import { PeerId } from "./display";
import { Timestamp } from "@/components/timestamp";

const phases: Record<Status, [Tone, string]> = {
  crawling: ["info", "Following matching links. The crawl may finish below its limit."],
  archiving: ["info", "Waiting for confirmation that captures were saved."],
  indexing: ["info", "Waiting for indexing outcomes, including any recorded parse errors."],
  completed: ["success", "All saved captures have indexing outcomes. This doesn’t guarantee successful responses, access or backups."],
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

type Props = { crawl: Crawl; scope: Scope; peer: PeerStatus; now: number; stale: boolean };

export function CrawlDetails({ crawl, scope, peer, now, stale }: Props) {
  const progress = (
    <InspectorSection title="Progress">
      <PropertyList rows={[
        ["Last update", <Timestamp value={crawl.updated} />],
        ["Started", <Timestamp value={crawl.started} />],
        ["Finished", crawl.finished ? <Timestamp value={crawl.finished} /> : "Not confirmed"],
        ["Duration", duration(crawl, now)],
        ["Starter", <PeerId peer={crawl.peer} yours={crawl.fleet === peer.fleetId} />],
        ["Crawl ID", <button className="text-left break-all hover:underline" title="Copy crawl ID" onClick={() => copyText(crawl.id)}>{crawl.id} <Copy className="inline size-3" /></button>],
      ]} />
      {!crawl.finished && <p className="text-[11px] text-muted-foreground">Last update shows confirmed progress, not a heartbeat.</p>}
    </InspectorSection>
  );
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs font-medium wrap-anywhere select-text">{crawl.pattern}</p>
        <div className="flex items-center justify-between gap-2 text-xs">
          <CrawlStatus status={crawl.status} />
          <span className="text-muted-foreground"><Timestamp value={crawl.updated} now={now} /></span>
        </div>
        {stale && <p className="text-xs text-warning-foreground">Showing an earlier summary for this selection.</p>}
        <p className="text-xs text-muted-foreground">{phases[crawl.status][1]}</p>
        <div className="grid grid-cols-3 gap-2 py-1 wrap-anywhere">
          {([ ["Saved", crawl.saved], ["Indexed", crawl.indexed], ["Limit", crawl.limit] ] as const).map(([label, value]) => (
            <div key={label}>
              <div className="text-[11px] text-muted-foreground">{label}</div>
              <div className="text-sm font-semibold tabular-nums">{formatNumber(value)}</div>
            </div>
          ))}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button size="xs" variant="outline" onClick={() => newCrawlSheet.set({ pattern: crawl.pattern, limit: crawl.limit, from: null })}>Crawl again</Button>
          {peer.peerId === crawl.peer && <Button size="xs" variant="outline" asChild><Link to="/logs">Starter logs</Link></Button>}
        </div>
      </InspectorSection>
      {crawl.saved === 0 && !crawl.finished ? (
        <>{progress}<InspectorSection title="Captures">No saved captures confirmed yet.</InspectorSection></>
      ) : <CaptureDetails scope={scope} crawl={crawl} fleet={peer.fleetId}>{progress}</CaptureDetails>}
    </>
  );
}
