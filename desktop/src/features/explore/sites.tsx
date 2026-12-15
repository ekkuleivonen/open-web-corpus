import { Globe, Search } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { emptyResult, Status, useRead } from "./reads";
import { linkedSitesSql, siteSql, suggestionsSql } from "./sql";

type SitesProps = {
  term: string;
  search: (term: string) => void;
  selected: string | null;
  open: (site: string) => void;
};

export function Sites(props: SitesProps) {
  const [input, setInput] = useState("");
  const term = input.trim().toLowerCase();
  return (
    <>
      <form className="mb-2 flex items-center gap-2" onSubmit={(event) => {
        event.preventDefault();
        if (term) props.search(term);
      }}>
        <Input type="search" aria-label="Search sites" placeholder="Search sites, for example wikipedia.org" value={input}
          onChange={(event) => setInput(event.target.value)} spellCheck={false} maxLength={255} />
        <Button type="submit" disabled={!term}><Search />Search</Button>
      </form>
      {props.term ? <Result {...props} search={(site) => { setInput(site); props.search(site); }} /> : (
        <p className="text-xs text-muted-foreground">Enter a site name or part of one to explore indexed pages. This won’t fetch any websites.</p>
      )}
    </>
  );
}

function Result({ term, search, selected, open }: SitesProps) {
  const site = useRead(siteSql(term));
  const centre = String(site.data?.rows[0]?.[0] ?? "");
  return (
    <>
      <Status query={site} label="Site" />
      {site.isSuccess && (centre
        ? <Graph key={centre} centre={centre} selected={selected} open={open} />
        : <Suggestions term={term} search={search} />)}
    </>
  );
}

function Suggestions({ term, search }: Pick<SitesProps, "term" | "search">) {
  const query = useRead(suggestionsSql(term));
  return (
    <div>
      <Status query={query} label="Suggestions" />
      {query.isSuccess && (query.data.rows.length ? <>
        <h2 className="mt-3 mb-2 font-medium">Choose a matching site</h2>
        {query.data.rows.map(([name]) => <button key={String(name)} onClick={() => search(String(name))}
          className="flex w-full items-center gap-2 rounded-md px-3 py-2 text-left wrap-anywhere hover:bg-accent">
          <Globe className="size-4 shrink-0" />{name}
        </button>)}
      </> : <p>{emptyResult(query.data.indexingUncertain, "matching sites with indexed pages")}</p>)}
    </div>
  );
}

function positions(count: number) {
  const sides = Math.floor((count + 1) / 4);
  const top = Math.ceil(count / 2) - sides;
  const bottom = count - top - 2 * sides;
  const row = (n: number, y: number) => Array.from({ length: n }, (_, i) => ({ x: (i + 0.5) * 100 / n, y }));
  const side = (n: number, x: number) => Array.from({ length: n }, (_, i) => ({ x, y: 10 + (i + 1) * 80 / (n + 1) }));
  return [...row(top, 10), ...side(sides, 87), ...row(bottom, 90).reverse(), ...side(sides, 13).reverse()];
}

function Graph({ centre, selected, open }: Pick<SitesProps, "selected" | "open"> & { centre: string }) {
  const query = useRead(linkedSitesSql(centre));
  const rows = query.isSuccess ? query.data.rows : [];
  const points = positions(rows.length);
  const [highlight, setHighlight] = useState<string | null>(null);
  const active = highlight ?? selected;
  const sources = rows.find(([name]) => name === highlight)?.[1];
  const hint = query.isSuccess && !rows.length
    ? emptyResult(query.data.indexingUncertain, "linked sites with pages")
    : "Choose a site to open its pages.";
  const node = (site: string, x: number, y: number, middle = false) => (
    <button key={site} title={site} aria-label={`Open pages on ${site}`} aria-pressed={selected === site}
      onMouseEnter={() => setHighlight(site)} onMouseLeave={() => setHighlight(null)}
      onFocus={() => setHighlight(site)} onBlur={() => setHighlight(null)} onClick={() => open(site)}
      style={{ left: `${x}%`, top: `${y}%` }}
      className={`absolute flex -translate-x-1/2 -translate-y-1/2 items-center justify-center gap-1.5 border px-2 font-medium shadow-xs outline-offset-2 hover:ring-2 hover:ring-info aria-pressed:ring-2 aria-pressed:ring-info ${middle
        ? "w-[36%] max-w-56 rounded-xl bg-primary py-3 text-primary-foreground"
        : "w-[23%] max-w-44 rounded-lg bg-panel py-2 text-xs"}`}>
      {middle && <Globe className="size-4 shrink-0" />}<span className="truncate">{site}</span>
    </button>
  );
  return (
    <>
      <Status query={query} label="Linked sites" />
      <p className="my-2 text-xs wrap-anywhere" aria-live="polite">
        {highlight ?? hint}{sources && ` · Linked from ${sources} ${sources === 1 ? "URL" : "URLs"} on ${centre}`}
      </p>
      <div role="group" aria-label={`Sites linked from ${centre}`} className="relative min-h-80 flex-1 rounded-xl border bg-muted/50">
        <svg aria-hidden="true" className="absolute inset-0 size-full text-muted-foreground">
          <defs><marker id="outgoing" markerWidth="8" markerHeight="8" refX="7" refY="4" orient="auto"><path d="M0 0L8 4L0 8Z" fill="currentColor" /></marker></defs>
          {points.map(({ x, y }, i) => {
            const length = y === 10 || y === 90 ? 0.83 : 0.65;
            return <line key={i} x1="50%" y1="50%" x2={`${50 + (x - 50) * length}%`} y2={`${50 + (y - 50) * length}%`}
              stroke="currentColor" markerEnd="url(#outgoing)" className={rows[i][0] === active ? "stroke-info stroke-2" : "opacity-60"} />;
          })}
        </svg>
        {node(centre, 50, 50, true)}
        {points.map(({ x, y }, i) => node(String(rows[i][0]), x, y))}
      </div>
    </>
  );
}
