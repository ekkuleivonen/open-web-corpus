import { ArrowUpRight, ChevronRight, Play } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { TableInfo, ViewInfo } from "@/lib/control";
import { formatDataType, quoteIdentifier } from "@/lib/sql";
import type { SqlFunction } from "./sql-functions";
import { useFunctions, useTables } from "./queries";

const GROUPS: { title: string; tables: string[] }[] = [
  { title: "Corpus", tables: ["hosts", "pages", "captures", "documents"] },
  { title: "Parsed", tables: ["dom", "links", "json", "csv"] },
];

const TABLE_HINTS: Record<string, string> = {
  hosts: "Summary counts per host",
  pages: "Latest clean capture per URL",
  captures: "All capture attempts and history",
  documents: "Kept text and parse errors",
  dom: "HTML and XML nodes",
  links: "Outgoing links per capture",
  json: "Parsed JSON values",
  csv: "Parsed CSV and TSV rows",
};

function insertableIdentifier(name: string): string {
  return /^[a-z_][a-z0-9_]*$/.test(name) ? name : quoteIdentifier(name);
}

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
  const { data: functions = [] } = useFunctions();
  const [open, setOpen] = useState<Set<string>>(() => new Set());
  function toggle(key: string) {
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }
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
          <h2 className="type-label px-2 pt-1 pb-1.5">{group.title}</h2>
          {group.tables.map((table) => (
            <TableEntry
              key={table.name}
              table={table}
              expanded={open.has(`table:${table.name}`)}
              onToggle={() => toggle(`table:${table.name}`)}
              onPreview={() => onPreview(table)}
              onInsert={onInsert}
            />
          ))}
        </section>
      ))}

      {functions.length > 0 && (
        <section>
          <h2 className="type-label px-2 pt-1 pb-1.5">Functions</h2>
          {functions.map((item) => (
            <FunctionEntry
              key={item.name}
              item={item}
              expanded={open.has(`function:${item.name}`)}
              onToggle={() => toggle(`function:${item.name}`)}
              onInsert={onInsert}
            />
          ))}
        </section>
      )}

      <section aria-label="Views" className="border-t pt-3">
        <h2 className="type-label px-2 pt-1 pb-1.5">Views</h2>
        {viewsError ? (
          <p className="px-2 py-1 text-[11px] leading-snug text-muted-foreground [overflow-wrap:anywhere]">
            {viewsError instanceof Error ? viewsError.message : String(viewsError)}
          </p>
        ) : sortedViews.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">No views yet.</p>
        ) : (
          sortedViews.map((view) => (
            <ViewEntry
              key={view.name}
              view={view}
              expanded={open.has(`view:${view.name}`)}
              onToggle={() => toggle(`view:${view.name}`)}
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

function ColumnList({ columns, onInsert }: { columns: TableInfo["columns"]; onInsert: (text: string) => void }) {
  return (
    <ul className="py-1">
      {columns.map((column) => (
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
      <div className="group/entry relative flex h-7 items-center rounded-md hover:bg-foreground/5">
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={expanded}
          className="flex h-full min-w-0 flex-1 items-center gap-1.5 px-1.5 text-left font-mono text-xs"
        >
          <ChevronRight className={cn("size-3.5 shrink-0 text-muted-foreground transition-transform", expanded && "rotate-90")} />
          <span className="truncate">{table.name}</span>
          <span className="ml-auto font-sans text-[11px] text-muted-foreground tabular-nums group-hover/entry:opacity-0 group-focus-within/entry:opacity-0">
            {table.columns.length}
          </span>
        </button>
        <div className="pointer-events-none absolute right-1 flex items-center gap-0.5 opacity-0 group-hover/entry:pointer-events-auto group-hover/entry:opacity-100 group-focus-within/entry:pointer-events-auto group-focus-within/entry:opacity-100">
          <button
            type="button"
            onClick={onPreview}
            title={`Run preview of ${table.name}`}
            aria-label={`Preview ${table.name}`}
            className="flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
          >
            <Play className="size-3" />
          </button>
        </div>
      </div>
      {expanded && (
        <div className="mb-2 ml-3.5 border-l pl-2.5">
          {TABLE_HINTS[table.name] && (
            <p className="px-1 pt-0.5 pb-1 text-[11px] text-muted-foreground">{TABLE_HINTS[table.name]}</p>
          )}
          <ColumnList columns={table.columns} onInsert={onInsert} />
        </div>
      )}
    </div>
  );
}

function FunctionEntry({
  item,
  expanded,
  onToggle,
  onInsert,
}: {
  item: SqlFunction;
  expanded: boolean;
  onToggle: () => void;
  onInsert: (text: string) => void;
}) {
  return (
    <div>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={expanded}
        className="flex h-7 w-full items-center gap-1.5 rounded-md px-1.5 text-left font-mono text-xs hover:bg-foreground/5"
      >
        <ChevronRight className={cn("size-3.5 shrink-0 text-muted-foreground transition-transform", expanded && "rotate-90")} />
        <span className="truncate">{item.name}</span>
        <span className="ml-auto font-sans text-[11px] text-muted-foreground">{item.type}</span>
      </button>
      {expanded && (
        <div className="mb-2 ml-3.5 border-l pl-2.5">
          <p className="px-1 pt-0.5 pb-1 text-[11px] text-muted-foreground">{item.hint}</p>
          <ul className="py-1">
            {item.examples.map((example) => (
              <li key={example}>
                <button
                  type="button"
                  onClick={() => onInsert(example)}
                  title="Click to insert at the cursor"
                  className="w-full rounded px-1 py-0.5 text-left font-mono text-[11px] wrap-anywhere hover:bg-foreground/5"
                >
                  {example}
                </button>
              </li>
            ))}
          </ul>
          {item.columns && <ColumnList columns={item.columns} onInsert={onInsert} />}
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
      <div className="group/entry relative flex h-7 items-center rounded-md hover:bg-foreground/5">
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={expanded}
          className="flex h-full min-w-0 flex-1 items-center gap-1.5 px-1.5 text-left font-mono text-xs"
        >
          <ChevronRight className={cn("size-3.5 shrink-0 text-muted-foreground transition-transform", expanded && "rotate-90")} />
          <span className="truncate">{qualified}</span>
          {view.error ? (
            <span
              title={view.error}
              aria-label={`Broken view ${qualified}`}
              className="ml-auto inline-block size-1.5 shrink-0 rounded-[1.5px] bg-destructive group-hover/entry:opacity-0 group-focus-within/entry:opacity-0"
            />
          ) : (
            <span className="ml-auto font-sans text-[11px] text-muted-foreground tabular-nums group-hover/entry:opacity-0 group-focus-within/entry:opacity-0">
              {view.columns.length}
            </span>
          )}
        </button>
        {(onPreview || onInspect) && (
          <div className="pointer-events-none absolute right-1 flex items-center gap-0.5 opacity-0 group-hover/entry:pointer-events-auto group-hover/entry:opacity-100 group-focus-within/entry:pointer-events-auto group-focus-within/entry:opacity-100">
            {onPreview && (
              <button
                type="button"
                onClick={onPreview}
                title={`Run preview of ${qualified}`}
                aria-label={`Preview ${qualified}`}
                className="flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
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
                className="flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
              >
                <ArrowUpRight className="size-3" />
              </button>
            )}
          </div>
        )}
      </div>
      {expanded && (
        <div className="mb-2 ml-3.5 border-l pl-2.5">
          {view.description && (
            <p className="px-1 pt-0.5 pb-1 text-[11px] text-muted-foreground wrap-anywhere">{view.description}</p>
          )}
          {view.error && (
            <p className="px-1 py-1 font-mono text-[11px] leading-snug text-destructive-foreground [overflow-wrap:anywhere]">
              {view.error}
            </p>
          )}
          <ul className="py-1">
            {view.columns.map((column) => (
              <li key={column.name}>
                <button
                  type="button"
                  onClick={() => onInsert(insertableIdentifier(column.name))}
                  title={column.description ? `${column.description} — click to insert` : "Click to insert at the cursor"}
                  className="flex w-full gap-2 rounded px-1 py-0.5 text-left text-[11px] hover:bg-foreground/5"
                >
                  <span className="truncate font-mono">{column.name}</span>
                  <span className="ml-auto shrink-0 text-muted-foreground">
                    {formatDataType(column.data_type)}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
