import { newCrawlSheet } from "@/app/session";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useStore } from "@/lib/store";
import { useStatus } from "@/features/peer/queries";
import { CrawlForm } from "./crawl-form";

export function NewCrawlDialog() {
  const initial = useStore(newCrawlSheet);
  const { data } = useStatus();
  if (!data?.peer) return null;
  const close = () => newCrawlSheet.set(null);

  return (
    <Dialog open={!!initial} onOpenChange={(open) => { if (!open) close(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New crawl request</DialogTitle>
          <DialogDescription>The connected peer can ask other peers to fetch pages. Closing this window does not stop a crawl.</DialogDescription>
        </DialogHeader>
        {initial && <CrawlForm initial={initial} scope={{ generation: data.generation, networkId: data.peer.networkId }} onDone={close} />}
      </DialogContent>
    </Dialog>
  );
}
