import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { control, type CrawlChoice, type NewCrawl } from "@/lib/control";

const PAUSE_MS = 600;

export type CrawlDraft = ReturnType<typeof useCrawlDraft>;

export function useCrawlDraft(initial: NewCrawl) {
  const [typed, setStart] = useState(initial.from);
  const [kind, choose] = useState<CrawlChoice["kind"] | null>(null);
  const [shown, show] = useState<CrawlChoice[]>();
  const [paused, pause] = useState("");
  const [edited, edit] = useState<string | null>(null);
  const [limit, setLimit] = useState(initial.limit?.toString() ?? "");
  return { typed, setStart, kind, choose, shown, show, paused, pause, edited, edit, limit, setLimit };
}

type Props = {
  initial: NewCrawl;
  draft: CrawlDraft;
  submit: (crawl: NewCrawl) => void;
  cancel: () => void;
  pending: boolean;
  error: unknown;
};

function Collect({ choices, selected, choose }: { choices: CrawlChoice[]; selected?: CrawlChoice; choose: (kind: CrawlChoice["kind"]) => void }) {
  return (
    <fieldset className="min-w-0 space-y-1.5">
      <legend className="text-xs font-medium">Collect</legend>
      <div className="divide-y overflow-hidden rounded-[var(--control-radius)] border">
        {choices.map((choice) => (
          <label key={choice.kind} className="flex items-start gap-2.5 px-3 py-2 text-[13px] has-checked:bg-accent">
            <input type="radio" name="collect" className="mt-0.5 size-3.5 shrink-0 accent-foreground"
              checked={choice.kind === selected?.kind} onChange={() => choose(choice.kind)} />
            <span className="wrap-anywhere">
              {choice.kind === "page" ? "Only this page" : (
                <>{choice.kind === "folder" ? "Pages under" : "All of"} <code>{choice.name}</code></>
              )}
              {choice.kind === "site" && <span className="mt-0.5 block text-[11px] text-muted-foreground">
                Includes every subdomain, like www.{choice.name}
              </span>}
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

export function CrawlForm({ initial, draft, submit, cancel, pending, error }: Props) {
  const { typed, setStart, kind, choose, shown, show, paused, pause, edited, edit, limit, setLimit } = draft;
  const opening = useQuery({
    queryKey: ["pattern-start", initial.pattern],
    queryFn: () => control.patternStart(initial.pattern),
    enabled: typed === null && !!initial.pattern,
    networkMode: "always",
    gcTime: 0,
  });
  const start = typed ?? opening.data ?? "";
  const from = start.trim();
  const choices = useQuery({
    queryKey: ["crawl-choices", from],
    queryFn: () => control.crawlChoices(from),
    enabled: !!from,
    networkMode: "always",
    gcTime: 0,
  });
  const latest = from ? choices.data ?? shown : undefined;
  if (latest !== shown) show(latest);
  useEffect(() => {
    const timer = window.setTimeout(() => pause(from), PAUSE_MS);
    return () => window.clearTimeout(timer);
  }, [from]);
  const invalid = choices.isError && paused === from;
  const offered = latest?.find((c) => c.pattern === initial.pattern);
  const settled = from ? !!latest || choices.isError : !opening.isFetching;
  const kept = !!initial.pattern && kind === null && edited === null && settled && !offered;
  const editing = edited !== null || kept;
  const selected = (kind ? latest?.find((c) => c.kind === kind) : offered) ?? latest?.[0];
  const pattern = edited?.trim() ?? (kept ? initial.pattern : selected?.pattern) ?? "";
  const check = useQuery({
    queryKey: ["check-pattern", pattern],
    queryFn: () => control.checkPattern(pattern),
    enabled: !!pattern,
    networkMode: "always",
    gcTime: 0,
    placeholderData: keepPreviousData,
  });
  const problem = check.data;
  const parsedLimit = limit ? Number(limit) : null;
  const limitInvalid = parsedLimit !== null && (parsedLimit < 1 || parsedLimit > 1_000_000);
  const ready = !pending && !limitInvalid && !!pattern && check.isSuccess && !check.isPlaceholderData && !problem && (from ? choices.isSuccess : editing);

  return (
    <form onSubmit={(event) => {
      event.preventDefault();
      if (ready) submit({ pattern, from: from || null, limit: parsedLimit });
    }}>
      <fieldset className="min-w-0 space-y-4" disabled={pending}>
        <div className="space-y-1.5">
          <Label htmlFor="crawl-start" className="text-xs">
            Start at {editing && <span className="font-normal text-muted-foreground">(optional)</span>}
          </Label>
          <Input id="crawl-start" autoFocus={!editing} value={start} required={!editing} aria-invalid={invalid}
            onChange={(event) => {
              const next = event.target.value;
              if (!editing && next.includes("*")) {
                setStart("");
                edit(next.trim());
                return;
              }
              if (!editing && !kind && selected) choose(selected.kind);
              setStart(next);
            }} placeholder="books.toscrape.com" className="font-mono text-xs" />
          {invalid && <p role="alert" className="text-xs text-destructive-foreground">{String(choices.error)}</p>}
        </div>
        {!editing && latest && <Collect choices={latest} selected={selected} choose={choose} />}
        <div className="space-y-1.5">
          <div className="grid grid-cols-[minmax(0,1fr)_7rem] items-end gap-3">
            <div className="space-y-1.5">
              <div className="flex h-4 items-center justify-between">
                <Label htmlFor="crawl-pattern" className="text-xs">Pattern</Label>
                {editing ? (
                  <Button
                    type="button"
                    variant="link"
                    size="xs"
                    className="h-auto px-0 text-[11px] font-normal text-muted-foreground hover:text-foreground"
                    onClick={() => { edit(null); choose("page"); }}
                  >
                    Use choices
                  </Button>
                ) : (
                  <Button
                    type="button"
                    variant="link"
                    size="xs"
                    className="h-auto px-0 text-[11px] font-normal text-muted-foreground hover:text-foreground"
                    onClick={() => edit(pattern)}
                  >
                    Edit
                  </Button>
                )}
              </div>
              {editing ? (
                <Input id="crawl-pattern" autoFocus required value={edited ?? initial.pattern} onChange={(event) => edit(event.target.value)}
                  aria-invalid={!!problem} aria-describedby={problem ? "pattern-error" : undefined} className="font-mono text-xs" />
              ) : (
                <div className="flex h-8 items-center rounded-[var(--control-radius)] border border-border/80 bg-muted/60 px-2.5">
                  <output
                    id="crawl-pattern"
                    title={pattern || undefined}
                    className={pattern ? "flex-1 truncate font-mono text-xs select-text" : "sr-only"}
                  >
                    {pattern}
                  </output>
                  {!pattern && (
                    <span className="truncate text-xs text-muted-foreground/65">Set from starting address</span>
                  )}
                </div>
              )}
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="crawl-limit" className="flex h-4 items-center text-xs">Capture limit</Label>
              <Input id="crawl-limit" inputMode="numeric" value={limit} placeholder="1000000" aria-invalid={limitInvalid} className="font-mono text-xs tabular-nums"
                onChange={(event) => setLimit(event.target.value.replace(/[^0-9]/g, "").slice(0, 7))} />
            </div>
          </div>
          <div className="flex flex-wrap items-center justify-end gap-1.5">
            {([25, 100, 1000] as const).map((preset) => (
              <Button
                key={preset}
                type="button"
                size="xs"
                variant={limit === String(preset) ? "secondary" : "ghost"}
                aria-pressed={limit === String(preset)}
                className="h-5 px-2 font-mono text-[11px]"
                onClick={() => setLimit(String(preset))}
              >
                {preset.toLocaleString()}
              </Button>
            ))}
            <Button
              type="button"
              size="xs"
              variant={limit === "" ? "secondary" : "ghost"}
              aria-pressed={limit === ""}
              className="h-5 px-2 text-[11px]"
              onClick={() => setLimit("")}
            >
              Max
            </Button>
          </div>
          {limitInvalid && (
            <p role="alert" className="text-xs text-destructive-foreground">
              Enter a capture limit between 1 and 1,000,000.
            </p>
          )}
          {editing && problem && <>
            <p id="pattern-error" role="alert" className="text-xs text-destructive-foreground">
              {problem.reason} {problem.fixes.length > 1 && "Did you mean one of these?"}
            </p>
            <div className="flex flex-wrap gap-1.5">
              {problem.fixes.map((fix) => <Button key={fix} type="button" variant="outline" size="xs"
                className="h-auto min-h-6 max-w-full font-mono whitespace-normal wrap-anywhere" onClick={() => edit(fix)}>{fix}</Button>)}
            </div>
            {problem.hint && <p className="text-[11px] text-muted-foreground wrap-anywhere">{problem.hint}</p>}
          </>}
          {check.isError && <p role="alert" className="text-xs text-destructive-foreground">{String(check.error)}</p>}
          <p className="text-[11px] text-muted-foreground">Follows matching links from the starting address, up to the capture limit.</p>
        </div>
        <div className="space-y-2">
          {!!error && <p id="crawl-refusal" role="alert"
            className="rounded-[var(--control-radius)] border border-destructive/35 bg-destructive/8 px-2.5 py-2 text-xs text-destructive-foreground select-text wrap-anywhere">
            {String(error)}
          </p>}
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" size="sm" onClick={cancel}>Cancel</Button>
            <Button type="submit" size="sm" className="transition-all disabled:delay-150" disabled={!ready} aria-describedby={error ? "crawl-refusal" : undefined}>
              {pending ? "Requesting…" : "Request crawl"}
            </Button>
          </div>
        </div>
      </fieldset>
    </form>
  );
}
