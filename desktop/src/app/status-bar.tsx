import { useMatches } from "@tanstack/react-router";
import { StateDot } from "@/components/state-dot";
import { useStatus } from "@/features/peers/queries";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const sampleData = useMatches({ select: (matches) => matches.some((match) => match.staticData.sampleData) });
  const peer = data?.peer;

  return (
    <footer className="flex h-6 shrink-0 items-center gap-4 border-t px-3 text-[11px] text-muted-foreground">
      <span className="flex items-center gap-1.5">
        <StateDot tone={peer ? "success" : isError ? "error" : "idle"} />
        {isPending ? "Asking the peer…" : isError ? "Peer unreachable" : peer ? "Peer running" : "No peer running"}
      </span>
      {data && <span>{data.network}</span>}
      {peer && <span>{peer.connectedPeers ?? 0} peers connected</span>}
      {peer && <span>{peer.activeCrawls} crawls running</span>}
      {peer?.reach && <span>{peer.reach}</span>}
      {sampleData && (
        <span className="ml-auto flex items-center gap-1.5" title="This screen shows made-up data until its control command exists">
          <StateDot tone="warning" />
          Sample data
        </span>
      )}
    </footer>
  );
}
