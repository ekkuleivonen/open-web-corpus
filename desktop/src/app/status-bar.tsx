import { UserPlus, X } from "lucide-react";
import { useOptionalResearch } from "@/app/research";
import { PeerClusterTiles } from "@/components/tile-meters";
import { openDialog } from "@/features/computers/list";
import { ComputersMenu } from "@/features/computers/menu";
import { InviteDialog } from "@/features/network/invitations";
import { isBrowserSandboxBlocked } from "@/features/peer/browser-sandbox";
import { useStatus } from "@/features/peer/queries";
import { UpdatePill } from "@/features/update/update-pill";
import { useStore } from "@/lib/store";
import { count, fetchMemoryText, formatNumber, networkLabel } from "@/lib/text";
import { inviting, lastActionError } from "@/app/session";

export function StatusBar() {
  const { data, isError, isPending } = useStatus();
  const actionError = useStore(lastActionError);
  const research = useOptionalResearch();
  const peer = data?.peer;
  const network = data?.network;
  const isSolo = Boolean(peer?.solo);
  const moving = peer?.moving ?? null;
  const skippedViews = moving?.skippedViews ?? [];
  const noNeighbours = Boolean(peer && Object.keys(peer.neighbours).length === 0);
  const alone = noNeighbours && (peer?.boardPeers ?? 0) <= 1;

  const sandboxBlocked = isBrowserSandboxBlocked(peer?.browser);
  const checkingBrowser = sandboxBlocked && Boolean(peer?.browser?.allowNoSandbox);
  const waiting = peer?.fetchMemory?.enough === false;
  const peerState = isPending
    ? "pending"
    : isError
      ? "error"
      : checkingBrowser
        ? "info"
        : sandboxBlocked || waiting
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
          ? "Checking…"
          : isError
            ? "Not answering"
            : checkingBrowser
              ? "Checking browser…"
              : sandboxBlocked
                ? "Browser sandbox blocked"
                : waiting
                  ? "Waiting for memory"
                  : peer
                    ? "Running"
                    : "Not running"}
      </span>
    </>
  );

  return (
    <footer className="type-telemetry flex h-6 shrink-0 items-center gap-2.5 overflow-hidden border-t bg-sidebar px-3 text-[11px] whitespace-nowrap text-muted-foreground">
      <button
        type="button"
        title={peer?.fetchMemory ? `Fetching: ${fetchMemoryText(peer.fetchMemory)}` : undefined}
        onClick={() => peer && openDialog.set({ peerId: peer.peerId })}
        className="flex shrink-0 cursor-default items-center gap-1.5 whitespace-nowrap hover:text-foreground"
      >
        {peerLabel}
      </button>
      {peer && (
        <div className="flex min-w-0 items-center gap-2.5 overflow-hidden">
          {isSolo ? (
            <span className="flex min-w-0 items-center gap-2.5">
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              {research && (
                <button
                  type="button"
                  onClick={() => research.openOperational("network")}
                  className="inline-flex shrink-0 cursor-default items-center gap-1 hover:text-foreground"
                >
                  <UserPlus className="size-3 text-info-foreground" />
                  <span className="font-sans font-medium tracking-normal text-info-foreground">
                    Join a network
                  </span>
                </button>
              )}
            </span>
          ) : (
            network && (
              <span className="flex min-w-0 items-center gap-2.5">
                <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
                <span className="flex min-w-0 items-center gap-1.5 truncate">
                  <span className="truncate font-sans text-[11px] font-medium tracking-normal text-foreground/85" title={peer.networkId}>
                    {networkLabel(network, peer.networkId)}
                  </span>
                  <span aria-hidden className="text-muted-foreground/50">·</span>
                  {alone ? (
                    <button
                      type="button"
                      onClick={() => inviting.set(true)}
                      className="inline-flex shrink-0 cursor-default items-center gap-1 hover:text-foreground"
                    >
                      <UserPlus className="size-3 text-info-foreground" />
                      <span className="font-sans font-medium tracking-normal text-info-foreground">Invite someone</span>
                    </button>
                  ) : research ? (
                    <button
                      type="button"
                      onClick={() => research.openOperational("network")}
                      className="shrink-0 cursor-default hover:text-foreground"
                    >
                      {count(peer.boardPeers, "peer")}
                    </button>
                  ) : (
                    <span className="shrink-0">{count(peer.boardPeers, "peer")}</span>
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
          {moving && (
            <span className="flex shrink-0 items-center gap-2.5">
              <span aria-hidden className="h-2.5 w-px shrink-0 bg-border" />
              <span
                role={moving.error ? "alert" : "status"}
                title={
                  skippedViews.length > 0
                    ? `Views with a name that was taken: ${skippedViews.join(", ")}`
                    : undefined
                }
                className={`whitespace-nowrap font-sans text-[11px] tracking-normal ${moving.error ? "text-warning-foreground" : "text-info-foreground"}`}
              >
                {moving.error
                  ? `Moving your pages paused: ${moving.error}`
                  : `Moving your pages (${formatNumber(moving.imported)} of ${formatNumber(moving.total)})…`}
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
        <ComputersMenu />
        {data && peer && <InviteDialog alone={isSolo} generation={data.generation} />}
      </span>
    </footer>
  );
}
