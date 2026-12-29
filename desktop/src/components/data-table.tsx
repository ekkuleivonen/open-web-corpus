import { type KeyboardEvent, type MouseEvent, type ReactNode, useEffect, useRef } from "react";
import { cn } from "cn";
import { MIN_COLUMN_WIDTH, useColumnWidths } from "./column-widths";
import { ResizeHandle } from "./layout/resizable";

export type Column<T> = {
  key: string;
  header: string;
  title?: string;
  sort?: { direction?: "ascending" | "descending"; toggle: () => void };
  cell: (row: T) => ReactNode;
  align?: "right";
  className?: string;
  fill?: boolean;
};

type DataTableProps<T> = {
  rows: T[];
  columns: Column<T>[];
  rowKey: (row: T) => string;
  selectedKey?: string | null;
  onSelect?: (row: T) => void;
  onContextMenu?: (row: T) => void;
  label: string;
  rememberWidthsAs?: string;
  animateArrival?: boolean;
};

const ARRIVAL_STAGGER_MS = 18;
const ARRIVAL_STAGGERED_ROWS = 15;
const PAGE_ROWS = 10;

export function DataTable<T>({
  rows,
  columns,
  rowKey,
  selectedKey,
  onSelect,
  onContextMenu,
  label,
  rememberWidthsAs,
  animateArrival = false,
}: DataTableProps<T>) {
  const body = useRef<HTMLTableSectionElement>(null);
  const headers = useRef<Record<string, HTMLTableCellElement | null>>({});
  const { widths, update, commit, replace } = useColumnWidths(rememberWidthsAs ?? null);
  const fixed = columns.every((column) => widths[column.key] !== undefined);
  const total = columns.reduce((sum, column) => sum + (widths[column.key] ?? 0), 0);
  const filler = fixed || !columns.some((column) => column.fill);
  const selectedIndex = rows.findIndex((row) => rowKey(row) === selectedKey);

  useEffect(() => {
    body.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [selectedKey]);

  const measured = (key: string) => widths[key] ?? headers.current[key]?.offsetWidth ?? MIN_COLUMN_WIDTH;

  function resizeColumn(key: string, width: number) {
    const current = Object.fromEntries(columns.map((column) => [column.key, measured(column.key)]));
    update({ ...widths, ...current, [key]: Math.max(MIN_COLUMN_WIDTH, Math.round(width)) });
  }

  function resetColumns() {
    replace(Object.fromEntries(Object.entries(widths).filter(([key]) => !columns.some((column) => column.key === key))));
  }

  function handleKey(event: KeyboardEvent) {
    if (rows.length === 0) return;
    const selected = selectedIndex < 0 ? null : rows[selectedIndex];
    if (selected && onContextMenu && (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey))) {
      event.preventDefault();
      onContextMenu(selected);
      return;
    }
    if (!onSelect) return;
    const last = rows.length - 1;
    const from = selectedIndex < 0 ? -1 : selectedIndex;
    const targets: Record<string, number> = {
      ArrowDown: Math.min(last, from + 1),
      ArrowUp: Math.max(0, from - 1),
      Home: 0,
      End: last,
      PageDown: Math.min(last, from + PAGE_ROWS),
      PageUp: Math.max(0, from - PAGE_ROWS),
    };
    const target = targets[event.key];
    if (target === undefined) return;
    event.preventDefault();
    onSelect(rows[target]);
  }

  function openContextMenu(event: MouseEvent, row: T) {
    if (!onContextMenu) return;
    event.preventDefault();
    onSelect?.(row);
    onContextMenu(row);
  }

  return (
    <div className="min-h-0 flex-1 overflow-auto focus-visible:outline-2 focus-visible:-outline-offset-2" tabIndex={0} onKeyDown={handleKey}>
      <table
        role="grid"
        aria-label={label}
        aria-rowcount={rows.length + 1}
        className="w-full border-separate border-spacing-0 text-xs"
        style={fixed ? { tableLayout: "fixed", width: `max(100%, ${total}px)` } : undefined}
      >
        {fixed && (
          <colgroup>
            {columns.map((column) => (
              <col key={column.key} style={{ width: widths[column.key] }} />
            ))}
            <col />
          </colgroup>
        )}
        <thead className="sticky top-0 z-10 bg-table-header">
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                title={column.title}
                aria-sort={column.sort?.direction}
                ref={(cell) => {
                  headers.current[column.key] = cell;
                }}
                className={cn(
                  "relative h-7 truncate border-b text-left font-mono text-[10px] font-medium tracking-[0.08em] uppercase whitespace-nowrap text-muted-foreground",
                  column.sort ? "px-1.5 first:pl-3 last:pr-3" : "px-3",
                  column.align === "right" && "text-right",
                )}
              >
                {column.sort ? (
                  <button type="button" className="uppercase tracking-[0.08em] hover:text-foreground" onClick={column.sort.toggle}>
                    {column.header}
                    {column.sort.direction && <span aria-hidden>{column.sort.direction === "ascending" ? " ↑" : " ↓"}</span>}
                  </button>
                ) : column.header}
                <ResizeHandle
                  edge="right"
                  size={() => measured(column.key)}
                  onResize={(width) => resizeColumn(column.key, width)}
                  onCommit={commit}
                  onReset={resetColumns}
                  label={`Resize ${column.header}`}
                />
              </th>
            ))}
            {filler && <th aria-hidden className={cn("border-b", !fixed && "w-full")} />}
          </tr>
        </thead>
        <tbody ref={body}>
          {rows.map((row, index) => {
            const key = rowKey(row);
            const selected = key === selectedKey;
            return (
              <tr
                key={key}
                aria-selected={selected}
                onMouseDown={(event) => {
                  if (event.button === 0) onSelect?.(row);
                }}
                onContextMenu={(event) => openContextMenu(event, row)}
                style={
                  animateArrival
                    ? { animationDelay: `${Math.min(index, ARRIVAL_STAGGERED_ROWS) * ARRIVAL_STAGGER_MS}ms` }
                    : undefined
                }
                className={cn(
                  "h-8 hover:bg-foreground/4",
                  animateArrival && "animate-[owc-row-in_240ms_ease-out_both] motion-reduce:animate-none",
                  "aria-selected:bg-found/22 aria-selected:hover:bg-found/26 dark:aria-selected:bg-found/13 dark:aria-selected:hover:bg-found/16 aria-selected:[&>td:first-child]:relative aria-selected:[&>td:first-child]:before:absolute aria-selected:[&>td:first-child]:before:top-1/2 aria-selected:[&>td:first-child]:before:left-0.5 aria-selected:[&>td:first-child]:before:size-2 aria-selected:[&>td:first-child]:before:-translate-y-1/2 aria-selected:[&>td:first-child]:before:bg-found-mark aria-selected:[&>td:first-child]:before:tile",
                )}
              >
                {columns.map((column) => (
                  <td
                    key={column.key}
                    className={cn(
                      "truncate border-b py-1.5 whitespace-nowrap",
                      column.sort ? "px-1.5 first:pl-3 last:pr-3" : "px-3",
                      column.align === "right" && "text-right font-mono tabular-nums",
                      !fixed && column.fill && "w-full min-w-36 max-w-0",
                      column.className,
                    )}
                  >
                    {column.cell(row)}
                  </td>
                ))}
                {filler && <td aria-hidden className="border-b" />}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
