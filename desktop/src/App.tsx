import { useCallback, useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { type NetworkStatus, type PeerStatus, fetchStatus } from "@/lib/peer";

type View =
  | { kind: "loading" }
  | { kind: "loaded"; status: NetworkStatus }
  | { kind: "failed"; message: string };

export function App() {
  const [view, setView] = useState<View>({ kind: "loading" });

  const refresh = useCallback(async () => {
    setView({ kind: "loading" });
    try {
      setView({ kind: "loaded", status: await fetchStatus() });
    } catch (error) {
      setView({ kind: "failed", message: String(error) });
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return (
    <main className="min-h-screen bg-background p-8 text-foreground">
      <Card className="mx-auto max-w-xl">
        <CardHeader>
          <CardTitle>Open Web Corpus</CardTitle>
          <CardDescription>{describe(view)}</CardDescription>
          <CardAction>
            <Button variant="outline" size="sm" onClick={refresh} disabled={view.kind === "loading"}>
              <RefreshCw />
              Refresh
            </Button>
          </CardAction>
        </CardHeader>
        <CardContent>{body(view)}</CardContent>
      </Card>
    </main>
  );
}

function describe(view: View) {
  switch (view.kind) {
    case "loading":
      return "Asking the peer…";
    case "failed":
      return "Could not reach the peer";
    case "loaded":
      return `Network ${view.status.network}`;
  }
}

function body(view: View) {
  switch (view.kind) {
    case "loading":
      return null;
    case "failed":
      return <p className="text-sm text-destructive">{view.message}</p>;
    case "loaded":
      return view.status.peer ? (
        <PeerDetails peer={view.status.peer} />
      ) : (
        <p className="text-sm text-muted-foreground">
          No peer is running. Start one with <code className="font-mono">owc peer start</code>.
        </p>
      );
  }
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
    <div className="space-y-4">
      <Badge>Running</Badge>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-2 text-sm">
        {rows.map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="break-all whitespace-pre-line font-mono">{value}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}
