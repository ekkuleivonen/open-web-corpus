import { ChevronRight, Table2 } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { TableInfo } from "@/lib/control";
import { useTables } from "./queries";

export function TableBrowser({ onPick }: { onPick: (table: TableInfo) => void }) {
  const tables = useTables().data ?? [];
  const [open, setOpen] = useState<string | null>(null);

  return (
    <div className="space-y-0.5 p-2">
      <h2 className="px-2 pt-1 pb-2 text-xs font-medium text-muted-foreground">Tables</h2>
      {tables.map((table) => {
        const expanded = open === table.name;
        return (
          <div key={table.name}>
            <div className="group flex items-center rounded-md hover:bg-accent">
              <button
                type="button"
                className="flex size-6 shrink-0 cursor-pointer items-center justify-center text-muted-foreground"
                onClick={() => setOpen(expanded ? null : table.name)}
                aria-label={expanded ? `Hide columns of ${table.name}` : `Show columns of ${table.name}`}
              >
                <ChevronRight className={cn("size-3.5 transition-transform", expanded && "rotate-90")} />
              </button>
              <button
                type="button"
                className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 py-1 pr-2 text-left font-mono text-xs"
                onClick={() => onPick(table)}
                title={table.summary}
              >
                <Table2 className="size-3.5 shrink-0 text-muted-foreground" />
                <span className="truncate">{table.name}</span>
              </button>
            </div>
            {expanded && (
              <ul className="mb-1 ml-6 border-l pl-2">
                {table.columns.map((column) => (
                  <li key={column.name} className="flex gap-2 py-0.5 text-[11px]" title={column.meaning}>
                    <span className="truncate font-mono">{column.name}</span>
                    <span className="ml-auto shrink-0 text-muted-foreground">{column.type}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        );
      })}
    </div>
  );
}
