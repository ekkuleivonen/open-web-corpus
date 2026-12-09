import { type KeyboardEvent, type MouseEvent, type ReactNode, useEffect, useRef } from "react";
import { cn } from "cn";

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
};

export function DataTable<T>({ rows, columns, rowKey, selectedKey, onSelect, onContextMenu, label }: DataTableProps<T>) {
  const body = useRef<HTMLTableSectionElement>(null);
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
      <table className="w-full border-separate border-spacing-0 text-xs">
        <thead className="sticky top-0 z-10 bg-background/90 backdrop-blur">
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                className={cn(
                  "h-7 border-b px-3 text-left text-[11px] font-medium whitespace-nowrap text-muted-foreground",
                  column.align === "right" && "text-right",
                )}
              >
                {column.header}
              </th>
            ))}
          </tr>
        </thead>
        <tbody ref={body}>
          {rows.map((row) => {
            const key = rowKey(row);
            const selected = key === selectedKey;
            return (
              <tr
                key={key}
                data-selected={selected}
                onMouseDown={() => onSelect?.(row)}
                onContextMenu={(event) => openContextMenu(event, row)}
                className={cn(
                  "h-8",
                  "data-[selected=true]:bg-foreground/6 group-focus-within/table:data-[selected=true]:bg-foreground/12",
                )}
              >
                {columns.map((column) => (
                  <td
                    key={column.key}
                    className={cn(
                      "border-b border-border/60 px-3 py-1.5 whitespace-nowrap",
                      column.align === "right" && "text-right font-mono tabular-nums",
                      column.className,
                    )}
                  >
                    {column.cell(row)}
                  </td>
                ))}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
