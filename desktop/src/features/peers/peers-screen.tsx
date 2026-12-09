import { RefreshCw } from "lucide-react";
import { Notice, Page, Section } from "@/components/layout/page";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { PeerStatus } from "@/lib/control";
import { useOwnPeers, useStatus } from "./queries";

export function PeersScreen() {
  const status = useStatus();

  return (
    <Page
      title="Peers"
      description={status.data && `Network ${status.data.network}`}
      actions={
        <Button variant="outline" size="sm" onClick={() => status.refetch()} disabled={status.isFetching}>
          <RefreshCw />
          Refresh
        </Button>
      }
    >
      <div className="mx-auto max-w-3xl space-y-8 p-5">
        <Section title="This computer">
          {status.isPending ? null : status.isError ? (
            <Notice>Could not reach the peer: {String(status.error)}</Notice>
          ) : status.data.peer ? (
            <PeerDetails peer={status.data.peer} />
          ) : (
            <Notice>
              No peer is running. Start one with <code className="font-mono">owc peer start</code>.
            </Notice>
          )}
        </Section>
        <OwnPeers />
      </div>
    </Page>
  );
}

function PeerDetails({ peer }: { peer: PeerStatus }) {
  const rows: [string, string][] = [
    ["Peer", peer.peerId],
    ["Reach", peer.reach ?? "unknown"],
    ["Connected peers", peer.connectedPeers?.toString() ?? "unknown"],
    ["Active crawls", peer.activeCrawls.toString()],
    ["Listening on", peer.listenAddresses.join("\n") || "nothing yet"],
  ];
  return (
    <div className="space-y-4 rounded-xl border bg-card p-4 shadow-xs/5">
      <Badge variant="success">Running</Badge>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-2 text-xs">
        {rows.map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="font-mono break-all whitespace-pre-line">{value}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function OwnPeers() {
  const peers = useOwnPeers().data ?? [];

  return (
    <Section
      title="Your peers"
      actions={
        <Badge variant="warning">Sample data</Badge>
      }
    >
      <div className="rounded-xl border bg-card shadow-xs/5">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Peer</TableHead>
              <TableHead>State</TableHead>
              <TableHead>Storage</TableHead>
              <TableHead>Doing</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {peers.map((peer) => (
              <TableRow key={peer.peerId}>
                <TableCell className="font-mono text-xs">
                  {peer.peerId}
                  {peer.thisMachine && <span className="ml-2 font-sans text-muted-foreground">this one</span>}
                </TableCell>
                <TableCell className="space-x-1">
                  <Badge variant={peer.online ? "success" : "secondary"}>{peer.online ? "online" : "offline"}</Badge>
                  <Badge variant="outline">{peer.open ? "open" : "not open"}</Badge>
                </TableCell>
                <TableCell>{peer.storageOffered}</TableCell>
                <TableCell className="text-muted-foreground">{peer.doing}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </Section>
  );
}
