import { useNavigate } from "@tanstack/react-router";
import { newCrawlSheet } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useStatus } from "@/features/peer/queries";
import type { NewCrawl, Scope } from "@/lib/control";
import { useStore } from "@/lib/store";
import { CrawlForm, useCrawlDraft } from "./crawl-form";
import { useRequestCrawl } from "./queries";

const pinned = "top-[8vh] max-h-[84vh] translate-y-0";

export function NewCrawlDialog() {
  const draft = useStore(newCrawlSheet);
  return draft && <RequestDialog {...draft} />;
}

function RequestDialog({ initial, scope }: { initial: NewCrawl; scope: Scope }) {
  const draft = useCrawlDraft(initial);
  const request = useRequestCrawl(scope);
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
        <CrawlForm initial={initial} draft={draft} submit={submit} cancel={close} pending={request.isPending} error={request.error} />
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
