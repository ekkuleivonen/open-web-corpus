import { Link, useMatches } from "@tanstack/react-router";
import { X } from "lucide-react";
import { StateDot } from "@/components/state-dot";
import { useStatus } from "@/features/peers/queries";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { lastActionError } from "./session";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const sampleData = useMatches({ select: (matches) => matches.some((match) => match.staticData.sampleData) });
  const actionError = useStore(lastActionError);
  const peer = data?.peer;

  const items = [
    data?.network,
    peer && (peer.connectedPeers === null ? "Connected peers unknown" : `${count(peer.connectedPeers, "peer")} connected`),
    peer && `${count(peer.activeCrawls, "crawl")} running`,
    peer && `Reach: ${peer.reach ?? "unknown"}`,
  ].filter((item): item is string => Boolean(item));

  return (
    <footer className="flex h-6 shrink-0 items-center gap-2.5 border-t px-3 text-[11px] text-muted-foreground tabular-nums">
      <Link to="/peers" className="flex cursor-default items-center gap-1.5 hover:text-foreground">
        <StateDot tone={peer ? "success" : isError ? "error" : "idle"} />
        {isPending ? "Asking the peer…" : isError ? "Peer unreachable" : peer ? "Peer running" : "No peer running"}
      </Link>
      {items.map((item) => (
        <span key={item} className="flex items-center gap-2.5">
          <span aria-hidden className="h-2.5 w-px bg-border" />
          {item}
        </span>
      ))}
      <span className="ml-auto flex min-w-0 items-center gap-3">
        {actionError && (
          <span role="alert" className="flex min-w-0 items-center gap-1.5 text-destructive-foreground">
            <StateDot tone="error" />
            <span className="truncate">{actionError.message}</span>
            <button
              type="button"
              onClick={() => lastActionError.set(null)}
              aria-label="Dismiss"
              className="rounded p-0.5 hover:bg-foreground/10"
            >
              <X className="size-3" />
            </button>
          </span>
        )}
        {sampleData && (
          <span className="flex shrink-0 items-center gap-1.5" title="This screen shows made-up data until its control command exists">
            <StateDot tone="warning" />
            Sample data
          </span>
        )}
      </span>
    </footer>
  );
}
