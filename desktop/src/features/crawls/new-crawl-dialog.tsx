import { useNavigate } from "@tanstack/react-router";
import { newCrawlSheet } from "@/app/session";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import type { NewCrawl, Scope } from "@/lib/control";
import { useStore } from "@/lib/store";
import { CrawlForm } from "./crawl-form";
import { useRequestCrawl } from "./queries";

export function NewCrawlDialog() {
  const draft = useStore(newCrawlSheet);
  return draft && <RequestDialog {...draft} />;
}

function RequestDialog({ initial, scope }: { initial: NewCrawl; scope: Scope }) {
  const request = useRequestCrawl(scope);
  const navigate = useNavigate();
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
      <DialogContent showCloseButton={!request.isPending}>
        <DialogHeader>
          <DialogTitle>New crawl request</DialogTitle>
          <DialogDescription>The connected peer can ask other peers to fetch pages. Closing this window does not stop a crawl.</DialogDescription>
        </DialogHeader>
        <CrawlForm initial={initial} submit={submit} cancel={close} pending={request.isPending} error={request.error} />
      </DialogContent>
    </Dialog>
  );
}
