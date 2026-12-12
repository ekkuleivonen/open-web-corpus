import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { FormError } from "@/components/ui/form-error";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useRequestCrawl } from "./queries";

export function CrawlForm({ onDone }: { onDone: () => void }) {
  const [pattern, setPattern] = useState("");
  const [from, setFrom] = useState("");
  const [limit, setLimit] = useState("");
  const requestCrawl = useRequestCrawl();

  function submit(event: FormEvent) {
    event.preventDefault();
    requestCrawl.mutate(
      { pattern: pattern.trim(), from: from.trim() || null, limit: limit ? Number(limit) : null },
      { onSuccess: onDone },
    );
  }

  return (
    <form onSubmit={submit} className="space-y-4">
      <div className="space-y-1.5">
        <Label htmlFor="crawl-pattern" className="text-xs">
          Address pattern
        </Label>
        <Input
          id="crawl-pattern"
          autoFocus
          value={pattern}
          onChange={(event) => setPattern(event.target.value)}
          placeholder="*.example.org/*"
          className="font-mono text-xs"
          required
        />
        <p className="text-[11px] text-muted-foreground">
          <code className="font-mono">*</code> matches anything. A pattern with no <code className="font-mono">*</code> is
          a single page.
        </p>
      </div>
      <div className="grid grid-cols-[1fr_7rem] gap-3">
        <div className="space-y-1.5">
          <Label htmlFor="crawl-from" className="text-xs">
            Start from <span className="font-normal text-muted-foreground">(optional)</span>
          </Label>
          <Input
            id="crawl-from"
            value={from}
            onChange={(event) => setFrom(event.target.value)}
            placeholder="en.wikipedia.org/wiki/Special:Categories"
            className="font-mono text-xs"
          />
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="crawl-limit" className="text-xs">
            Page limit
          </Label>
          <Input
            id="crawl-limit"
            inputMode="numeric"
            value={limit}
            onChange={(event) => setLimit(event.target.value.replace(/[^0-9]/g, ""))}
            placeholder="none"
            className="font-mono text-xs tabular-nums"
          />
        </div>
      </div>
      <FormError error={requestCrawl.error} />
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={requestCrawl.isPending || pattern.trim() === ""}>
          {requestCrawl.isPending ? "Crawling…" : "Request crawl"}
        </Button>
      </div>
    </form>
  );
}
