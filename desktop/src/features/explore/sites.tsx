import { Globe, Search } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { SiteGraph } from "./site-graph";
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
    <Status query={site} label="Site">
      {site.isSuccess && (centre
        ? <Graph key={centre} centre={centre} selected={selected} open={open} />
        : <Suggestions term={term} search={search} />)}
    </Status>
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

function Graph({ centre, selected, open }: Pick<SitesProps, "selected" | "open"> & { centre: string }) {
  const query = useRead(linkedSitesSql(centre));
  const hint = query.isSuccess && !query.data.rows.length
    ? emptyResult(query.data.indexingUncertain, "linked sites with pages")
    : "Choose a site to open its pages. Drag to move it.";
  const counts = query.isSuccess && query.data.rows.length ? "Arrows count distinct source URLs. " : "";
  return (
    <>
      <Status query={query} label="Linked sites" />
      <SiteGraph centre={centre} rows={query.isSuccess ? query.data.rows : []} selected={selected} open={open} hint={counts + hint} />
    </>
  );
}
