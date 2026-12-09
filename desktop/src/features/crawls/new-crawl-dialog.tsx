import { useSyncExternalStore } from "react";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { CrawlForm } from "./crawl-form";

const listeners = new Set<() => void>();
let open = false;

export function setNewCrawlOpen(value: boolean) {
  open = value;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function NewCrawlDialog() {
  const isOpen = useSyncExternalStore(subscribe, () => open);

  return (
    <Dialog open={isOpen} onOpenChange={setNewCrawlOpen}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New crawl request</DialogTitle>
          <DialogDescription>Ask for a site that is missing or stale. The network schedules it at once.</DialogDescription>
        </DialogHeader>
        <CrawlForm onDone={() => setNewCrawlOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}
