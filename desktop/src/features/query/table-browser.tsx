import { ChevronRight, Play } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { TableInfo } from "@/lib/control";
import { useTables } from "./queries";

const GROUPS: { title: string; tables: string[] }[] = [
  { title: "Corpus", tables: ["hosts", "pages", "captures", "documents"] },
  { title: "Parsed", tables: ["dom", "links", "json", "csv"] },
  { title: "Network", tables: ["peers", "members", "crawl_requests", "leases", "removals", "removed_captures"] },
];

type TableBrowserProps = {
  onPreview: (table: TableInfo) => void;
  onInsert: (text: string) => void;
};

export function TableBrowser({ onPreview, onInsert }: TableBrowserProps) {
  const { data: tables = [], error } = useTables();
  const [open, setOpen] = useState<string | null>(null);
  const grouped = GROUPS.map((group) => ({
    title: group.title,
    tables: group.tables.flatMap((name) => tables.filter((table) => table.name === name)),
  })).filter((group) => group.tables.length > 0);
  const known = new Set(GROUPS.flatMap((group) => group.tables));
  const others = tables.filter((table) => !known.has(table.name));
  if (others.length > 0) grouped.push({ title: "Other", tables: others });

  return (
    <div className="space-y-4 p-2">
      {error && (
        <p className="px-2 pt-1 text-[11px] leading-snug text-muted-foreground [overflow-wrap:anywhere]">
          {error instanceof Error ? error.message : String(error)}
        </p>
      )}
      {grouped.map((group) => (
        <section key={group.title}>
          <h2 className="px-2 pt-1 pb-1.5 text-[11px] font-medium text-muted-foreground">{group.title}</h2>
          {group.tables.map((table) => (
            <TableEntry
              key={table.name}
              table={table}
              expanded={open === table.name}
              onToggle={() => setOpen(open === table.name ? null : table.name)}
              onPreview={() => onPreview(table)}
              onInsert={onInsert}
            />
          ))}
        </section>
      ))}
    </div>
  );
}

type TableEntryProps = {
  table: TableInfo;
  expanded: boolean;
  onToggle: () => void;
  onPreview: () => void;
  onInsert: (text: string) => void;
};

function TableEntry({ table, expanded, onToggle, onPreview, onInsert }: TableEntryProps) {
  return (
    <div>
      <div className="group/entry flex h-7 items-center rounded-md hover:bg-foreground/5">
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={expanded}
          className="flex h-full min-w-0 flex-1 items-center gap-1.5 pl-1.5 text-left font-mono text-xs"
        >
          <ChevronRight className={cn("size-3.5 shrink-0 text-muted-foreground transition-transform", expanded && "rotate-90")} />
          <span className="truncate">{table.name}</span>
          <span className="ml-auto pr-1 font-sans text-[11px] text-muted-foreground tabular-nums">
            {table.columns.length}
          </span>
        </button>
        <button
          type="button"
          onClick={onPreview}
          title={`Replace the query with a preview of ${table.name}`}
          aria-label={`Preview ${table.name}`}
          className="mr-1 flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground opacity-0 group-hover/entry:opacity-100 hover:bg-foreground/10 hover:text-foreground focus-visible:opacity-100"
        >
          <Play className="size-3" />
        </button>
      </div>
      {expanded && (
        <div className="mb-2 ml-3.5 border-l pl-2.5">
          <ul className="py-1">
            {table.columns.map((column) => (
              <li key={column.name}>
                <button
                  type="button"
                  onClick={() => onInsert(column.name)}
                  title="Click to insert at the cursor"
                  className="flex w-full gap-2 rounded px-1 py-0.5 text-left text-[11px] hover:bg-foreground/5"
                >
                  <span className="truncate font-mono">{column.name}</span>
                  <span className="ml-auto shrink-0 text-muted-foreground">{column.type}</span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
