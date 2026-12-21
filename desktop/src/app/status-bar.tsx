import { Link } from "@tanstack/react-router";
import { X } from "lucide-react";
import { useOptionalTabs } from "@/app/tabs";
import { StateDot } from "@/components/state-dot";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { useStatus } from "@/features/peer/queries";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { lastActionError } from "./session";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const actionError = useStore(lastActionError);
  const tabs = useOptionalTabs();
  const peer = data?.peer;

  const items = [
    data?.network && peer && networkHeading(data.network, peer.networkId, peer.boardPeers),
    peer && Object.keys(peer.neighbours).length === 0 && "Looking for other peers",
    peer && `${count(peer.activeCrawls, "crawl")} running`,
  ].filter((item): item is string => Boolean(item));

  const peerLabel = (
    <>
      <StateDot tone={peer ? "success" : isError ? "error" : "idle"} />
      {isPending ? "Asking the peer…" : isError ? "Peer unreachable" : peer ? "Peer running" : "No peer running"}
    </>
  );

  return (
    <footer className="flex h-6 shrink-0 items-center gap-2.5 border-t px-3 text-[11px] text-muted-foreground tabular-nums">
      {tabs ? (
        <button
          type="button"
          onClick={() => tabs.openUtilityTab("peer")}
          className="flex cursor-default items-center gap-1.5 hover:text-foreground"
        >
          {peerLabel}
        </button>
      ) : (
        <Link to="/peer" className="flex cursor-default items-center gap-1.5 hover:text-foreground">
          {peerLabel}
        </Link>
      )}
      {items.map((item) => (
        <span key={item} className="flex items-center gap-2.5">
          <span aria-hidden className="h-2.5 w-px bg-border" />
          {item}
        </span>
      ))}
      <span className="ml-auto flex min-w-0 items-center gap-2.5">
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
        <NetworkSwitcher />
      </span>
    </footer>
  );
}

function networkHeading(name: string, id: string, boardPeers: number) {
  const short = id.slice(0, 12);
  return `${name === short ? short : `${name} · ${short}`} · ${count(boardPeers, "peer")} on the board`;
}
