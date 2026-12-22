import { Link } from "@tanstack/react-router";
import { X } from "lucide-react";
import { useOptionalTabs } from "@/app/tabs";
import { StateDot } from "@/components/state-dot";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { isBrowserSandboxBlocked } from "@/features/peer/browser-sandbox";
import { useStatus } from "@/features/peer/queries";
import { UpdatePill } from "@/features/update/update-pill";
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

  const sandboxBlocked = isBrowserSandboxBlocked(peer?.browser);
  const checkingBrowser = sandboxBlocked && Boolean(peer?.browser?.allowNoSandbox);

  const peerLabel = (
    <>
      <StateDot
        tone={
          isError
            ? "error"
            : checkingBrowser
              ? "info"
              : sandboxBlocked
                ? "warning"
                : peer
                  ? "success"
                  : "idle"
        }
      />
      {isPending
        ? "Asking the peer…"
        : isError
          ? "Peer unreachable"
          : checkingBrowser
            ? "Checking browser…"
            : sandboxBlocked
              ? "Browser sandbox blocked"
              : peer
                ? "Peer running"
                : "No peer running"}
    </>
  );

  return (
    <footer className="flex h-6 shrink-0 items-center gap-2.5 overflow-hidden border-t px-3 text-[11px] whitespace-nowrap text-muted-foreground tabular-nums">
      {tabs ? (
        <button
          type="button"
          onClick={() => tabs.openUtilityTab("peer")}
          className="flex shrink-0 cursor-default items-center gap-1.5 whitespace-nowrap hover:text-foreground"
        >
          {peerLabel}
        </button>
      ) : (
        <Link to="/peer" className="flex shrink-0 cursor-default items-center gap-1.5 whitespace-nowrap hover:text-foreground">
          {peerLabel}
        </Link>
      )}
      {items.length > 0 && (
        <div className="flex min-w-0 items-center gap-2.5 overflow-hidden">
          {items.map((item, index) => (
            <span
              key={item}
              className={
                index === 0 ? "flex min-w-0 items-center gap-2.5" : "flex shrink-0 items-center gap-2.5"
              }
            >
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              <span className={index === 0 ? "min-w-0 truncate" : "whitespace-nowrap"}>{item}</span>
            </span>
          ))}
        </div>
      )}
      <span className="ml-auto flex min-w-0 items-center gap-2.5">
        {actionError && (
          <span role="alert" className="flex min-w-0 items-center gap-1.5 text-destructive-foreground">
            <StateDot tone="error" />
            <span className="min-w-0 truncate">{actionError.message}</span>
            <button
              type="button"
              onClick={() => lastActionError.set(null)}
              aria-label="Dismiss"
              className="shrink-0 rounded p-0.5 hover:bg-foreground/10"
            >
              <X className="size-3" />
            </button>
          </span>
        )}
        <UpdatePill peerVersion={peer?.softwareVersion} />
        <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
        <NetworkSwitcher />
      </span>
    </footer>
  );
}

function networkHeading(name: string, id: string, boardPeers: number) {
  const short = id.slice(0, 12);
  return `${name === short ? short : `${name} · ${short}`} · ${count(boardPeers, "peer")} on the board`;
}
