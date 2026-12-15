import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { useNavigate } from "@tanstack/react-router";
import type { NewCrawl, Scope } from "@/lib/control";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useRequestCrawl } from "./queries";

export function CrawlForm({ initial, scope, onDone }: { initial: NewCrawl; scope: Scope; onDone: () => void }) {
  const [pattern, setPattern] = useState(initial.pattern);
  const [from, setFrom] = useState(initial.from ?? "");
  const [limit, setLimit] = useState(initial.limit?.toString() ?? "");
  const requestCrawl = useRequestCrawl(scope);
  const navigate = useNavigate();

  function submit(event: FormEvent) {
    event.preventDefault();
    requestCrawl.mutate({
      scope, id: crypto.randomUUID(),
      request: { pattern: pattern.trim(), from: from.trim() || null, limit: limit ? Number(limit) : null },
    });
    onDone();
    void navigate({ to: "/crawls" });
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
            Capture limit
          </Label>
          <Input
            id="crawl-limit"
            inputMode="numeric"
            value={limit}
            onChange={(event) => setLimit(event.target.value.replace(/[^0-9]/g, ""))}
            placeholder="1000000"
            className="font-mono text-xs tabular-nums"
          />
        </div>
      </div>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={requestCrawl.isPending || pattern.trim() === ""}>
          Request crawl
        </Button>
      </div>
    </form>
  );
}
