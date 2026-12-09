import { newCrawlSheet } from "@/app/session";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useStore } from "@/lib/store";
import { CrawlForm } from "./crawl-form";

export function NewCrawlDialog() {
  const open = useStore(newCrawlSheet);

  return (
    <Dialog open={open} onOpenChange={newCrawlSheet.set}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New crawl request</DialogTitle>
          <DialogDescription>Ask for a site that is missing or stale. The network schedules it at once.</DialogDescription>
        </DialogHeader>
        <CrawlForm onDone={() => newCrawlSheet.set(false)} />
      </DialogContent>
    </Dialog>
  );
}
