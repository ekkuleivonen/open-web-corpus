import { ChevronRight, FileText } from "lucide-react";
import { Timestamp } from "@/components/timestamp";
import { Branch, Portion } from "./reads";
import { branchSql, capture, type Capture, historySql, hostsSql } from "./sql";

type PagesProps = { site: string; selected: string | null; open: (url: string) => void };

export function Pages(props: PagesProps) {
  return (
    <Portion label="Hosts" sql={(offset) => hostsSql(props.site, offset)}>
      {(rows) => rows.map(([host]) => (
        <Branch key={String(host)} name={String(host)}>
          <Paths {...props} host={String(host)} prefix="/" />
        </Branch>
      ))}
    </Portion>
  );
}

function Paths(props: PagesProps & { host: string; prefix: string }) {
  const { site, host, prefix, open, selected } = props;
  return (
    <Portion label="Pages" sql={(offset) => branchSql(site, host, prefix, offset)}>
      {(rows) => rows.map(([folder, url]) => folder !== null ? (
        <Branch key={String(folder)} name={String(folder)}>
          <Paths {...props} prefix={prefix + folder} />
        </Branch>
      ) : (
        <button key={String(url)} aria-pressed={selected === url} onClick={() => open(String(url))}
          className="flex w-full items-center gap-2 rounded-md px-2 py-2 text-left font-mono text-xs wrap-anywhere hover:bg-accent aria-pressed:bg-selected">
          <FileText className="size-4 shrink-0 text-muted-foreground" />{url}<ChevronRight className="ml-auto size-4 shrink-0" />
        </button>
      ))}
    </Portion>
  );
}

type HistoryProps = { site: string; url: string; selected: Capture | null; open: (capture: Capture) => void };

export function History({ site, url, selected, open }: HistoryProps) {
  return (
    <Portion label="Captures" sql={(offset) => historySql(site, url, offset)}>
      {(rows) => <>
        <p className="my-2 text-xs text-muted-foreground">Newest first · Changes compare document bytes with the next capture below.</p>
        <ol className="ml-1 border-l">
          {rows.map(capture).map((item) => (
            <li key={item.id} className="relative py-0.5 pl-4">
              <span className={`absolute top-5 -left-1 size-2 rounded-full ${item.flags || item.outcome === "No response" ? "bg-warning" : "bg-info"}`} />
              <button onClick={() => open(item)} aria-pressed={selected?.id === item.id}
                className="flex w-full items-center gap-3 rounded-lg border border-transparent p-3 text-left hover:bg-accent aria-pressed:bg-selected">
                <span className="min-w-0 flex-1 space-y-1 text-xs wrap-anywhere">
                  <span className="block font-medium"><Timestamp value={item.time} /></span>
                  <span className="block">{item.outcome} {item.format} {item.redirect && `→ ${item.redirect}`}</span>
                  {item.flags && <span className="block text-warning-foreground">{item.flags}</span>}
                </span>
                <span className="text-xs text-muted-foreground">{item.change}</span>
                <ChevronRight className="size-4 shrink-0" />
              </button>
            </li>
          ))}
        </ol>
      </>}
    </Portion>
  );
}
