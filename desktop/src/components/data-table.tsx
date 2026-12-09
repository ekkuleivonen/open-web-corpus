import { type KeyboardEvent, type MouseEvent, type ReactNode, useEffect, useRef } from "react";
import { cn } from "cn";
import { MIN_COLUMN_WIDTH, useColumnWidths } from "./column-widths";
import { ResizeHandle } from "./layout/resizable";

export type Column<T> = {
  key: string;
  header: string;
  cell: (row: T) => ReactNode;
  align?: "right";
  className?: string;
};

type DataTableProps<T> = {
  rows: T[];
  columns: Column<T>[];
  rowKey: (row: T) => string;
  selectedKey?: string | null;
  onSelect?: (row: T) => void;
  onContextMenu?: (row: T) => void;
  label: string;
  animateArrival?: boolean;
};

const ARRIVAL_STAGGER_MS = 18;
const ARRIVAL_STAGGERED_ROWS = 15;

export function DataTable<T>({
  rows,
  columns,
  rowKey,
  selectedKey,
  onSelect,
  onContextMenu,
  label,
  animateArrival = false,
}: DataTableProps<T>) {
  const body = useRef<HTMLTableSectionElement>(null);
  const headers = useRef<Record<string, HTMLTableCellElement | null>>({});
  const { widths, update, reset } = useColumnWidths(label);
  const fixed = columns.every((column) => widths[column.key] !== undefined);
  const total = columns.reduce((sum, column) => sum + (widths[column.key] ?? 0), 0);

  const measured = (key: string) => widths[key] ?? headers.current[key]?.offsetWidth ?? MIN_COLUMN_WIDTH;

  function resizeColumn(key: string, width: number) {
    const current = Object.fromEntries(columns.map((column) => [column.key, measured(column.key)]));
    update({ ...widths, ...current, [key]: Math.max(MIN_COLUMN_WIDTH, Math.round(width)) });
  }

  function resetColumns() {
    const others = Object.fromEntries(Object.entries(widths).filter(([key]) => !columns.some((column) => column.key === key)));
    if (Object.keys(others).length === 0) reset();
    else update(others);
  }

  const selectedIndex = rows.findIndex((row) => rowKey(row) === selectedKey);

  useEffect(() => {
    body.current?.querySelector('[data-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [selectedKey]);

  function moveSelection(event: KeyboardEvent) {
    if (!onSelect || rows.length === 0) return;
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const next = selectedIndex < 0 ? 0 : Math.min(rows.length - 1, Math.max(0, selectedIndex + step));
    onSelect(rows[next]);
  }

  function openContextMenu(event: MouseEvent, row: T) {
    if (!onContextMenu) return;
    event.preventDefault();
    onSelect?.(row);
    onContextMenu(row);
  }

  return (
    <div className="group/table min-h-0 flex-1 overflow-auto outline-none" tabIndex={0} onKeyDown={moveSelection} aria-label={label}>
      <table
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
        <thead className="sticky top-0 z-10 bg-background/90 backdrop-blur">
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                ref={(cell) => {
                  headers.current[column.key] = cell;
                }}
                className={cn(
                  "relative h-7 truncate border-b px-3 text-left text-[11px] font-medium whitespace-nowrap text-muted-foreground",
                  column.align === "right" && "text-right",
                )}
              >
                {column.header}
                <ResizeHandle
                  edge="right"
                  size={() => measured(column.key)}
                  onResize={(width) => resizeColumn(column.key, width)}
                  onReset={resetColumns}
                  label={`Resize ${column.header}`}
                />
              </th>
            ))}
            {fixed && <th aria-hidden className="border-b" />}
          </tr>
        </thead>
        <tbody ref={body}>
          {rows.map((row, index) => {
            const key = rowKey(row);
            const selected = key === selectedKey;
            return (
              <tr
                key={key}
                data-selected={selected}
                onMouseDown={() => onSelect?.(row)}
                onContextMenu={(event) => openContextMenu(event, row)}
                style={
                  animateArrival
                    ? { animationDelay: `${Math.min(index, ARRIVAL_STAGGERED_ROWS) * ARRIVAL_STAGGER_MS}ms` }
                    : undefined
                }
                className={cn(
                  "h-8",
                  animateArrival && "animate-[owc-row-in_240ms_ease-out_both] motion-reduce:animate-none",
                  "data-[selected=true]:bg-foreground/6 group-focus-within/table:data-[selected=true]:bg-foreground/12",
                )}
              >
                {columns.map((column) => (
                  <td
                    key={column.key}
                    className={cn(
                      "truncate border-b border-border/60 px-3 py-1.5 whitespace-nowrap",
                      column.align === "right" && "text-right font-mono tabular-nums",
                      column.className,
                    )}
                  >
                    {column.cell(row)}
                  </td>
                ))}
                {fixed && <td aria-hidden className="border-b border-border/60" />}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
