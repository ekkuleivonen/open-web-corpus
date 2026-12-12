import { EmptyState, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { copyText } from "@/lib/native";
import { useStartPeer, useStatus } from "./queries";

export function PeerScreen() {
  const status = useStatus();
  const peer = status.data?.peer;

  return (
    <Screen title="Peer" subtitle={status.data ? `This computer's peer in ${status.data.network}` : "This computer's peer"}>
      {status.data?.peer === null && <StartPeer network={status.data.network} />}
      {status.isError ? (
        <EmptyState>Could not reach the peer: {status.error.message}</EmptyState>
      ) : peer ? (
        <div className="space-y-3 p-4 text-[13px]">
          <PropertyList
            rows={[
              ["Peer id", <span className="font-mono break-all select-text">{peer.peerId}</span>],
              ["Active crawls", peer.activeCrawls.toString()],
            ]}
          />
          <Button variant="outline" size="xs" onClick={() => copyText(peer.peerId)}>
            Copy peer id
          </Button>
        </div>
      ) : null}
    </Screen>
  );
}

function StartPeer({ network }: { network: string }) {
  const start = useStartPeer();
  return (
    <div className="flex shrink-0 flex-col gap-1.5 border-b bg-panel px-4 py-2 text-xs text-muted-foreground">
      <div className="flex items-center gap-3">
        <span className="min-w-0 flex-1">This computer's peer is not running in {network}.</span>
        <Button size="xs" disabled={start.isPending} onClick={() => start.mutate(network)}>
          {start.isPending ? "Starting…" : "Start"}
        </Button>
      </div>
      {start.isError && (
        <p role="alert" className="whitespace-pre-wrap text-destructive-foreground select-text">
          {start.error instanceof Error ? start.error.message : String(start.error)}
        </p>
      )}
    </div>
  );
}
