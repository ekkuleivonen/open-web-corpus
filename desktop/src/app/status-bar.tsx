import { Link } from "@tanstack/react-router";
import { UserPlus, X } from "lucide-react";
import { useOptionalResearch } from "@/app/research";
import { PeerClusterTiles } from "@/components/tile-meters";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { useChoices } from "@/features/network/queries";
import { isBrowserSandboxBlocked } from "@/features/peer/browser-sandbox";
import { useStatus } from "@/features/peer/queries";
import { UpdatePill } from "@/features/update/update-pill";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { lastActionError, openSoloOnboarding } from "@/app/session";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const choices = useChoices().data;
  const actionError = useStore(lastActionError);
  const research = useOptionalResearch();
  const peer = data?.peer;
  const network = data?.network;
  const isSolo = Boolean(peer?.solo);
  const isLocalSolo = isSolo && !choices?.selected?.ssh;
  const soloImport = peer?.soloImport ?? null;
  const skippedViews = soloImport?.skippedViews ?? [];
  const shortNetworkId = peer ? peer.networkId.slice(0, 12) : null;
  const noNeighbours = Boolean(peer && Object.keys(peer.neighbours).length === 0);

  const sandboxBlocked = isBrowserSandboxBlocked(peer?.browser);
  const checkingBrowser = sandboxBlocked && Boolean(peer?.browser?.allowNoSandbox);
  const peerState = isPending
    ? "pending"
    : isError
      ? "error"
      : checkingBrowser
        ? "info"
        : sandboxBlocked
          ? "warning"
          : peer
            ? "running"
            : "idle";
  const peerLabel = (
    <>
      <PeerClusterTiles
        state={peerState}
        boardPeers={peer?.boardPeers ?? 0}
        activeCrawls={peer?.activeCrawls ?? 0}
      />
      <span className="font-mono text-[10.5px] tracking-[0.04em] uppercase text-foreground/85">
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
      </span>
    </>
  );

  return (
    <footer className="type-telemetry flex h-6 shrink-0 items-center gap-2.5 overflow-hidden border-t bg-sidebar px-3 text-[11px] whitespace-nowrap text-muted-foreground">
      {research ? (
        <button
          type="button"
          onClick={() => research.openOperational("peer")}
          className="flex shrink-0 cursor-default items-center gap-1.5 whitespace-nowrap hover:text-foreground"
        >
          {peerLabel}
        </button>
      ) : (
        <Link to="/peer" className="flex shrink-0 cursor-default items-center gap-1.5 whitespace-nowrap hover:text-foreground">
          {peerLabel}
        </Link>
      )}
      {peer && (
        <div className="flex min-w-0 items-center gap-2.5 overflow-hidden">
          {isSolo ? (
            <span className="flex min-w-0 items-center gap-2.5">
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              <span className="font-sans text-[11px] font-medium tracking-normal text-foreground/85">
                Solo mode
              </span>
              <span aria-hidden className="text-muted-foreground/50">·</span>
              {isLocalSolo ? (
                <button
                  type="button"
                  onClick={() => openSoloOnboarding("welcome")}
                  className="inline-flex shrink-0 cursor-default items-center gap-1 hover:text-foreground"
                >
                  <UserPlus className="size-3 text-info-foreground" />
                  <span className="font-sans font-medium tracking-normal text-info-foreground">
                    Start or join a network
                  </span>
                </button>
              ) : (
                <span className="font-sans text-[11px] tracking-normal text-muted-foreground">
                  Remote solo peer
                </span>
              )}
            </span>
          ) : (
            network && shortNetworkId && (
              <span className="flex min-w-0 items-center gap-2.5">
                <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
                <span className="flex min-w-0 items-center gap-1.5 truncate">
                  {network !== shortNetworkId && (
                    <>
                      <span className="truncate font-sans text-[11px] font-medium tracking-normal text-foreground/85">
                        {network}
                      </span>
                      <span aria-hidden className="text-muted-foreground/50">·</span>
                    </>
                  )}
                  <span className="shrink-0 text-muted-foreground/85">{shortNetworkId}</span>
                  <span aria-hidden className="text-muted-foreground/50">·</span>
                  {research ? (
                    <button
                      type="button"
                      onClick={() => research.openOperational("network")}
                      className="inline-flex shrink-0 cursor-default items-center gap-1 hover:text-foreground"
                    >
                      {peer.boardPeers <= 1 && noNeighbours ? (
                        <>
                          <UserPlus className="size-3 text-info-foreground" />
                          <span className="font-sans font-medium tracking-normal text-info-foreground">Invite a peer</span>
                        </>
                      ) : (
                        <span>{count(peer.boardPeers, "peer")} on the board</span>
                      )}
                    </button>
                  ) : (
                    <span className="shrink-0">{count(peer.boardPeers, "peer")} on the board</span>
                  )}
                </span>
              </span>
            )
          )}
          {!isSolo && noNeighbours && peer.boardPeers > 1 && (
            <span className="flex shrink-0 items-center gap-2.5">
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              <span className="whitespace-nowrap font-sans text-[11px] tracking-normal">Looking for other peers</span>
            </span>
          )}
          {soloImport && (
            <span className="flex shrink-0 items-center gap-2.5">
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              <span
                role={soloImport.error ? "alert" : "status"}
                title={
                  skippedViews.length > 0
                    ? `Skipped solo views (existing fleet views kept): ${skippedViews.join(", ")}`
                    : undefined
                }
                className={`whitespace-nowrap font-sans text-[11px] tracking-normal ${soloImport.error ? "text-warning-foreground" : "text-info-foreground"}`}
              >
                {soloImport.error
                  ? `Solo import paused: ${soloImport.error}`
                  : `Importing solo data (${soloImport.imported}/${soloImport.total})…`}
                {skippedViews.length > 0 && ` · Skipped views: ${skippedViews.join(", ")}`}
              </span>
            </span>
          )}
          <span className="flex shrink-0 items-center gap-2.5">
            <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
            {research ? (
              <button
                type="button"
                onClick={() => research.openOperational("crawls")}
                className="cursor-default whitespace-nowrap text-foreground/80 hover:text-foreground"
              >
                {count(peer.activeCrawls, "crawl")} running
              </button>
            ) : (
              <span className="whitespace-nowrap text-foreground/80">
                {count(peer.activeCrawls, "crawl")} running
              </span>
            )}
          </span>
        </div>
      )}
      <span className="ml-auto flex min-w-0 items-center gap-2.5">
        {actionError && (
          <span role="alert" className="flex min-w-0 items-center gap-1.5 font-sans tracking-normal text-destructive-foreground">
            <span aria-hidden="true" className="inline-block size-1.5 shrink-0 rounded-[1px] bg-destructive" />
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
