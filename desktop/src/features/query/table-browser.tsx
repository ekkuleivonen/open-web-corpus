import { AlertTriangle, ArrowUpRight, ChevronRight, Play } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { TableInfo, ViewInfo } from "@/lib/control";
import { formatDataType } from "@/lib/sql";
import { useTables } from "./queries";

const GROUPS: { title: string; tables: string[] }[] = [
  { title: "Corpus", tables: ["hosts", "pages", "captures", "documents"] },
  { title: "Parsed", tables: ["dom", "links", "json", "csv"] },
];

type TableBrowserProps = {
  onPreview: (table: TableInfo) => void;
  onPreviewView?: (view: ViewInfo) => void;
  onInspectView?: (view: ViewInfo) => void;
  onInsert: (text: string) => void;
  views?: ViewInfo[];
  viewsError?: unknown;
};

export function TableBrowser({
  onPreview,
  onPreviewView,
  onInspectView,
  onInsert,
  views = [],
  viewsError,
}: TableBrowserProps) {
  const { data: tables = [], error } = useTables();
  const [open, setOpen] = useState<string | null>(null);
  const grouped = GROUPS.map((group) => ({
    title: group.title,
    tables: group.tables.flatMap((name) => tables.filter((table) => table.name === name)),
  })).filter((group) => group.tables.length > 0);
  const known = new Set(GROUPS.flatMap((group) => group.tables));
  const others = tables.filter((table) => !known.has(table.name));
  if (others.length > 0) grouped.push({ title: "Other", tables: others });
  const sortedViews = [...views].sort((a, b) => a.name.localeCompare(b.name));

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
              expanded={open === `table:${table.name}`}
              onToggle={() => setOpen(open === `table:${table.name}` ? null : `table:${table.name}`)}
              onPreview={() => onPreview(table)}
              onInsert={onInsert}
            />
          ))}
        </section>
      ))}

      <section aria-label="Views" className="border-t pt-3">
        <h2 className="px-2 pt-1 pb-1.5 text-[11px] font-medium text-muted-foreground">Views</h2>
        {viewsError ? (
          <p className="px-2 py-1 text-[11px] leading-snug text-muted-foreground [overflow-wrap:anywhere]">
            {viewsError instanceof Error ? viewsError.message : String(viewsError)}
          </p>
        ) : sortedViews.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">No views saved yet.</p>
        ) : (
          sortedViews.map((view) => (
            <ViewEntry
              key={view.name}
              view={view}
              expanded={open === `view:${view.name}`}
              onToggle={() => setOpen(open === `view:${view.name}` ? null : `view:${view.name}`)}
              onPreview={onPreviewView ? () => onPreviewView(view) : undefined}
              onInspect={onInspectView ? () => onInspectView(view) : undefined}
              onInsert={onInsert}
            />
          ))
        )}
      </section>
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

type ViewEntryProps = {
  view: ViewInfo;
  expanded: boolean;
  onToggle: () => void;
  onPreview?: () => void;
  onInspect?: () => void;
  onInsert: (text: string) => void;
};

function ViewEntry({ view, expanded, onToggle, onPreview, onInspect, onInsert }: ViewEntryProps) {
  const qualified = `views.${view.name}`;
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
          <span className="truncate">{qualified}</span>
          {view.error && (
            <span
              title={view.error}
              aria-label={`Broken view ${qualified}`}
              className="shrink-0 text-destructive-foreground"
            >
              <AlertTriangle className="size-3" aria-hidden="true" />
            </span>
          )}
          <span className="ml-auto pr-1 font-sans text-[11px] text-muted-foreground tabular-nums">
            {view.columns.length}
          </span>
        </button>
        {onPreview && (
          <button
            type="button"
            onClick={onPreview}
            title={`Replace the query with a preview of ${qualified}`}
            aria-label={`Preview ${qualified}`}
            className="flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground opacity-0 group-hover/entry:opacity-100 hover:bg-foreground/10 hover:text-foreground focus-visible:opacity-100"
          >
            <Play className="size-3" />
          </button>
        )}
        {onInspect && (
          <button
            type="button"
            onClick={onInspect}
            title={`Inspect ${qualified} in Views`}
            aria-label={`Inspect ${qualified}`}
            className="mr-1 flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground opacity-0 group-hover/entry:opacity-100 hover:bg-foreground/10 hover:text-foreground focus-visible:opacity-100"
          >
            <ArrowUpRight className="size-3" />
          </button>
        )}
      </div>
      {expanded && (
        <div className="mb-2 ml-3.5 border-l pl-2.5">
          <div className="pt-1 pb-0.5">
            <button
              type="button"
              onClick={() => onInsert(qualified)}
              title={`Insert ${qualified} at the cursor`}
              className="rounded px-1 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-foreground/5 hover:text-foreground"
            >
              Insert {qualified}
            </button>
          </div>
          {view.error && (
            <p className="px-1 py-1 text-[11px] leading-snug text-destructive-foreground [overflow-wrap:anywhere]">
              {view.error}
            </p>
          )}
          <ul className="py-1">
            {view.columns.map((column) => (
              <li key={column.name}>
                <button
                  type="button"
                  onClick={() => onInsert(column.name)}
                  title="Click to insert at the cursor"
                  className="flex w-full flex-col rounded px-1 py-0.5 text-left text-[11px] hover:bg-foreground/5"
                >
                  <span className="flex w-full gap-2">
                    <span className="truncate font-mono">{column.name}</span>
                    <span className="ml-auto shrink-0 text-muted-foreground">
                      {formatDataType(column.data_type)}
                    </span>
                  </span>
                  {column.description && (
                    <span className="truncate text-[10.5px] text-muted-foreground">{column.description}</span>
                  )}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
