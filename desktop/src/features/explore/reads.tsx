import { queryOptions, useQuery } from "@tanstack/react-query";
import { ChevronRight, FolderClosed, FolderOpen } from "lucide-react";
import { createContext, type ReactNode, useContext, useState } from "react";
import { Button } from "@/components/ui/button";
import { control, type Scope, type Value } from "@/lib/control";
import { portion } from "./sql";

export const Lookup = createContext<{ scope: Scope; search: number; visible: boolean } | null>(null);

export function read(scope: Scope, search: number, sql: string) {
  return queryOptions({
    queryKey: ["explore", scope, search, sql],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 0,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export function useRead(sql: string) {
  const { scope, search, visible } = useContext(Lookup)!;
  return useQuery({ ...read(scope, search, sql), meta: { skipRefresh: !visible } });
}

function inSentence(label: string) {
  return label.replace(/^[A-Z][a-z]/, (start) => start.toLowerCase());
}

export function Status({ query, label }: { query: ReturnType<typeof useRead>; label: string }) {
  if (query.isError) return (
    <div role="alert" className="space-x-2 py-1 text-xs wrap-anywhere text-destructive-foreground select-text">
      {label} unavailable: {String(query.error)}
      <Button size="xs" variant="outline" onClick={() => void query.refetch()}>Try again</Button>
    </div>
  );
  const colour = query.data?.indexingUncertain ? "text-warning-foreground" : "text-muted-foreground";
  return <p role="status" className={`py-1 text-[11px] wrap-anywhere ${colour}`}>
    {query.isPending ? `Reading ${inSentence(label)}…` : `${label} · ${query.data.coverage}`}
  </p>;
}

export function emptyResult(indexingUncertain: boolean, what: string) {
  return indexingUncertain ? `Check indexing before ruling out ${what}.` : `No ${what} in this result.`;
}

type PortionProps = {
  label: string;
  sql: (offset: number) => string;
  onMove?: () => void;
  children: (rows: Value[][]) => ReactNode;
};

export function Portion({ label, sql, onMove, children }: PortionProps) {
  const [offset, setOffset] = useState(0);
  function move(next: number) {
    setOffset(next);
    onMove?.();
  }
  const query = useRead(sql(offset));
  const rows = query.isSuccess ? query.data.rows : [];
  return (
    <>
      <Status query={query} label={label} />
      {query.isSuccess && (rows.length ? children(rows.slice(0, portion))
        : <p className="py-2 text-xs">{emptyResult(query.data.indexingUncertain, inSentence(label))}</p>)}
      {(offset > 0 || rows.length > portion) && <div className="flex items-center gap-2 py-2 text-xs">
        <Button size="xs" variant="outline" disabled={!offset} onClick={() => move(offset - portion)}>Previous</Button>
        {rows.length > 0 && <span>{offset + 1}–{offset + Math.min(rows.length, portion)}</span>}
        <Button size="xs" variant="outline" disabled={rows.length <= portion} onClick={() => move(offset + portion)}>Next</Button>
      </div>}
    </>
  );
}

export function Branch({ name, children }: { name: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const Icon = open ? FolderOpen : FolderClosed;
  return (
    <div>
      <button aria-expanded={open} onClick={() => setOpen(!open)} className="flex w-full items-center gap-2 rounded-md p-2 text-left font-medium wrap-anywhere hover:bg-accent">
        <ChevronRight className={`size-3 shrink-0 ${open ? "rotate-90" : ""}`} />
        <Icon className="size-4 shrink-0 text-info-foreground" />{name}
      </button>
      {open && <div className="ml-3 border-l pl-3">{children}</div>}
    </div>
  );
}
