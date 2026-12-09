import { Plus } from "lucide-react";
import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useRequestCrawl } from "./queries";

export function CrawlForm() {
  const [pattern, setPattern] = useState("");
  const [from, setFrom] = useState("");
  const [limit, setLimit] = useState("");
  const requestCrawl = useRequestCrawl();

  function submit(event: FormEvent) {
    event.preventDefault();
    requestCrawl.mutate(
      { pattern: pattern.trim(), from: from.trim() || null, limit: limit ? Number(limit) : null },
      {
        onSuccess: () => {
          setPattern("");
          setFrom("");
          setLimit("");
        },
      },
    );
  }

  return (
    <form onSubmit={submit} className="space-y-4 rounded-xl border bg-card p-4 shadow-xs/5">
      <div className="space-y-1.5">
        <Label htmlFor="crawl-pattern">Address pattern</Label>
        <Input
          id="crawl-pattern"
          value={pattern}
          onChange={(event) => setPattern(event.target.value)}
          placeholder="*.example.org/*"
          className="font-mono"
          required
        />
        <p className="text-xs text-muted-foreground">
          <code className="font-mono">*</code> matches anything. A pattern with no <code className="font-mono">*</code> is
          a single page.
        </p>
      </div>
      <div className="grid grid-cols-[1fr_8rem] gap-3">
        <div className="space-y-1.5">
          <Label htmlFor="crawl-from">Start from (optional)</Label>
          <Input
            id="crawl-from"
            value={from}
            onChange={(event) => setFrom(event.target.value)}
            placeholder="en.wikipedia.org/wiki/Special:Categories"
            className="font-mono"
          />
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="crawl-limit">Page limit</Label>
          <Input
            id="crawl-limit"
            type="number"
            min={1}
            value={limit}
            onChange={(event) => setLimit(event.target.value)}
            placeholder="none"
          />
        </div>
      </div>
      <div className="flex justify-end">
        <Button type="submit" size="sm" disabled={requestCrawl.isPending || pattern.trim() === ""}>
          <Plus />
          Request crawl
        </Button>
      </div>
    </form>
  );
}
