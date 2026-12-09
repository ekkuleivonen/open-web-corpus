import { Link, useMatches } from "@tanstack/react-router";
import { StateDot } from "@/components/state-dot";
import { useStatus } from "@/features/peers/queries";
import { count } from "@/lib/text";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const sampleData = useMatches({ select: (matches) => matches.some((match) => match.staticData.sampleData) });
  const peer = data?.peer;

  const items = [
    data?.network,
    peer && count(peer.connectedPeers ?? 0, "peer") + " connected",
    peer && `${count(peer.activeCrawls, "crawl")} running`,
    peer && (peer.reach ? `Reach: ${peer.reach}` : "Reach: unknown"),
  ].filter(Boolean);

  return (
    <footer className="flex h-6 shrink-0 items-center gap-2.5 border-t px-3 text-[11px] text-muted-foreground tabular-nums">
      <Link to="/peers" className="flex cursor-default items-center gap-1.5 hover:text-foreground">
        <StateDot tone={peer ? "success" : isError ? "error" : "idle"} />
        {isPending ? "Asking the peer…" : isError ? "Peer unreachable" : peer ? "Peer running" : "No peer running"}
      </Link>
      {items.map((item) => (
        <span key={item as string} className="flex items-center gap-2.5">
          <span aria-hidden className="h-2.5 w-px bg-border" />
          {item}
        </span>
      ))}
      {sampleData && (
        <span className="ml-auto flex items-center gap-1.5" title="This screen shows made-up data until its control command exists">
          <StateDot tone="warning" />
          Sample data
        </span>
      )}
    </footer>
  );
}
