import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { Scope } from "@/lib/control";
import { validKey } from "./history";
import { useWatchCrawl } from "./queries";

export function WatchCrawl({ scope, watched, back }: { scope: Scope; watched: (key: string) => void; back: () => void }) {
  const [input, setInput] = useState("");
  const [invalid, setInvalid] = useState(false);
  const watch = useWatchCrawl(scope);
  return (
    <form className="space-y-4" onSubmit={(event) => {
      event.preventDefault();
      const key = input.trim();
      if (!validKey(key)) return setInvalid(true);
      watch.mutate(key, { onSuccess: () => watched(key) });
    }}>
      <div className="space-y-1.5">
        <Label htmlFor="watch-crawl-key" className="text-xs">Crawl key</Label>
        <Input id="watch-crawl-key" autoFocus placeholder="example.com/abc123" className="font-mono text-xs" value={input}
          aria-invalid={invalid} disabled={watch.isPending} onChange={(event) => {
            setInput(event.target.value);
            setInvalid(false);
            watch.reset();
          }} />
        {invalid && <p role="alert" className="text-xs text-destructive-foreground">Enter a crawl key like example.com/abc123.</p>}
        {watch.isError && <p role="alert" className="text-xs text-destructive-foreground wrap-anywhere">Could not watch crawl: {String(watch.error)}</p>}
      </div>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" disabled={watch.isPending} onClick={back}>Back</Button>
        <Button size="sm" disabled={watch.isPending}>{watch.isPending ? "Watching…" : "Watch crawl"}</Button>
      </div>
    </form>
  );
}
