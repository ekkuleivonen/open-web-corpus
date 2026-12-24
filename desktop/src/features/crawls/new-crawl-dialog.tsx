import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { newCrawlSheet, watchedCrawl } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useStatus } from "@/features/peer/queries";
import type { NewCrawl, Scope } from "@/lib/control";
import { useStore } from "@/lib/store";
import { CrawlForm } from "./crawl-form";
import { useRequestCrawl } from "./queries";
import { WatchCrawl } from "./watch-crawl";

const pinned = "top-[8vh] max-h-[84vh] translate-y-0";

export function NewCrawlDialog() {
  const draft = useStore(newCrawlSheet);
  return draft && <RequestDialog {...draft} />;
}

function RequestDialog({ initial, scope }: { initial: NewCrawl; scope: Scope }) {
  const request = useRequestCrawl(scope);
  const [watching, setWatching] = useState(false);
  const navigate = useNavigate();
  const research = useOptionalResearch();
  const status = useStatus();
  const isSolo = Boolean(status.data?.peer?.solo);
  const singlePeerNetwork = Boolean(
    status.data?.peer && !isSolo && status.data.peer.boardPeers <= 1,
  );
  const close = () => newCrawlSheet.set(null);

  function submit(crawl: NewCrawl) {
    request.mutate(crawl, {
      onSuccess: () => {
        close();
        void navigate({ to: "/crawls" });
      },
    });
  }

  if (watching) {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) close(); }}>
        <DialogContent className={pinned}>
          <DialogHeader>
            <DialogTitle>Watch a crawl</DialogTitle>
            <DialogDescription>Adds a crawl someone else started to your list.</DialogDescription>
          </DialogHeader>
          <WatchCrawl scope={scope} back={() => setWatching(false)} watched={(key) => {
            watchedCrawl.set(key);
            close();
            void navigate({ to: "/crawls" });
          }} />
        </DialogContent>
      </Dialog>
    );
  }

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !request.isPending) close(); }}>
      <DialogContent className={pinned} showCloseButton={!request.isPending}>
        <DialogHeader>
          <DialogTitle>New crawl request</DialogTitle>
          <DialogDescription>
            {isSolo
              ? "Captures public pages to this computer. Closing this window does not stop a crawl."
              : "The connected peer can ask other peers to capture pages. Closing this window does not stop a crawl."}
          </DialogDescription>
        </DialogHeader>
        <CrawlForm initial={initial} submit={submit} cancel={close} pending={request.isPending} error={request.error} />
        <Button type="button" variant="link" size="xs" className="justify-self-start px-0 text-muted-foreground" disabled={request.isPending}
          onClick={() => setWatching(true)}>
          Watch a crawl by its key
        </Button>
        {singlePeerNetwork && (
          <div className="flex items-center justify-between gap-2 rounded-md border bg-panel/60 px-3 py-2 text-xs">
            <span className="text-muted-foreground">Capturing on 1 computer only.</span>
            <button
              type="button"
              onClick={() => {
                close();
                if (research) research.openOperational("network");
                else void navigate({ to: "/network" });
              }}
              className="shrink-0 font-medium text-info-foreground hover:underline"
            >
              Add a peer for faster crawls →
            </button>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
