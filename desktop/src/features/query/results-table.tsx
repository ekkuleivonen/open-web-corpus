import { Copy, Download, Filter, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useOptionalResearch } from "@/app/research";
import { extractSqlTable } from "@/app/research-state";
import { type Column, DataTable } from "@/components/data-table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { QueryResult, Value } from "@/lib/control";
import { toCsv, toTsv, tsvRow } from "@/lib/csv";
import { copyText, exportCsv, showContextMenu } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";

type ResultRow = { index: number; values: Value[] };
type SortState = { column: number; direction: "ascending" | "descending" } | null;
type ColumnFilter = { columnIndex: number; columnName: string; value: Value };

const COPIED_MS = 1500;

function isHttpUrl(value: Value): value is string {
  return typeof value === "string" && (value.startsWith("https://") || value.startsWith("http://"));
}

function compareValues(a: Value, b: Value): number {
  if (a === b) return 0;
  if (a === null) return 1;
  if (b === null) return -1;
  if (typeof a === "number" && typeof b === "number") return a - b;
  if (typeof a === "boolean" && typeof b === "boolean") return Number(a) - Number(b);
  return String(a).localeCompare(String(b), undefined, { numeric: true });
}

function exportStem(sql?: string): string {
  const table = sql ? extractSqlTable(sql) : null;
  const safe = table ? table.replace(/[^a-z0-9._-]+/gi, "-") : "sql";
  return `owc-${safe}`;
}

function formatElapsed(elapsedMs: number): string {
  if (elapsedMs < 1000) return `${Math.max(1, Math.round(elapsedMs))} ms`;
  return `${(elapsedMs / 1000).toFixed(1)} s`;
}

export function ResultsTable({
  result,
  sql,
  sqlChanged = false,
  onRerun,
}: {
  result: QueryResult;
  sql?: string;
  sqlChanged?: boolean;
  onRerun?: () => void;
}) {
  const research = useOptionalResearch();
  const [selected, setSelected] = useState<number | null>(null);
  const [copied, setCopied] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const [filterText, setFilterText] = useState("");
  const [columnFilter, setColumnFilter] = useState<ColumnFilter | null>(null);
  const [sort, setSort] = useState<SortState>(null);
  const copiedTimer = useRef<number | undefined>(undefined);

  useEffect(() => () => window.clearTimeout(copiedTimer.current), []);

  const allRows = useMemo<ResultRow[]>(() => result.rows.map((values, index) => ({ index, values })), [result]);
  const isFiltered = Boolean(filterText.trim() || columnFilter);
  const rows = useMemo<ResultRow[]>(() => {
    let list = allRows;
    if (columnFilter) {
      list = list.filter((row) => row.values[columnFilter.columnIndex] === columnFilter.value);
    }
    const query = filterText.trim().toLowerCase();
    if (query) {
      list = list.filter((row) => row.values.some((cell) => cell !== null && String(cell).toLowerCase().includes(query)));
    }
    if (sort) {
      const sign = sort.direction === "ascending" ? 1 : -1;
      list = [...list].sort((a, b) => sign * compareValues(a.values[sort.column] ?? null, b.values[sort.column] ?? null));
    }
    return list;
  }, [allRows, columnFilter, filterText, sort]);

  const columns = useMemo<Column<ResultRow>[]>(
    () =>
      result.columns.map((name, columnIndex) => ({
        key: `${columnIndex}:${name}`,
        header: name,
        align: result.rows.some((row) => typeof row[columnIndex] === "number") ? "right" : undefined,
        className: "font-mono max-w-[48ch]",
        sort: {
          direction: sort?.column === columnIndex ? sort.direction : undefined,
          toggle: () =>
            setSort((current) =>
              current?.column === columnIndex && current.direction === "ascending"
                ? { column: columnIndex, direction: "descending" }
                : current?.column === columnIndex
                  ? null
                  : { column: columnIndex, direction: "ascending" },
            ),
        },
        cell: (row) => {
          const val = row.values[columnIndex];
          if (research && isHttpUrl(val)) {
            return (
              <button
                type="button"
                onClick={(event) => {
                  event.stopPropagation();
                  research.openBrowse(val, {
                    autoFetch: false,
                    newResearch: event.metaKey || event.ctrlKey,
                  });
                }}
                className="max-w-full truncate text-left underline decoration-muted-foreground/40 underline-offset-2 hover:text-primary hover:decoration-primary"
                title={`Open ${val} in Browse`}
              >
                {val}
              </button>
            );
          }
          return <Cell value={val} />;
        },
      })),
    [result, sort, research],
  );
  const selectedRow = selected === null ? null : allRows[selected] ?? null;

  function copyVisible() {
    copyText(toTsv(result.columns, rows.map((row) => row.values)));
    setCopied(true);
    window.clearTimeout(copiedTimer.current);
    copiedTimer.current = window.setTimeout(() => setCopied(false), COPIED_MS);
  }

  function exportVisibleCsv() {
    setExportError(null);
    exportCsv(`${exportStem(sql)}.csv`, toCsv(result.columns, rows.map((row) => row.values))).catch((error: unknown) =>
      setExportError(error instanceof Error ? error.message : String(error)),
    );
  }

  function openMenu(row: ResultRow) {
    const urlValue = row.values.find(isHttpUrl);
    void showContextMenu([
      ...(research && urlValue
        ? [
            { label: "Open URL in Browse", action: () => research.openBrowse(urlValue, { autoFetch: false }) },
            {
              label: "Open URL in new research",
              action: () => research.openBrowse(urlValue, { autoFetch: false, newResearch: true }),
            },
          ]
        : []),
      { label: "Copy row", action: () => copyText(tsvRow(row.values)) },
      { label: isFiltered ? `Copy ${rows.length} filtered rows` : "Copy all rows", action: copyVisible },
    ]);
  }

  return (
    <>
      <div className="flex min-h-8 shrink-0 flex-wrap items-center gap-2 border-b py-1 pr-2 pl-4 text-[11px] text-muted-foreground">
        <span className="shrink-0 tabular-nums">
          {isFiltered
            ? `${formatNumber(rows.length)} of ${count(result.rows.length, "row")} loaded`
            : count(result.rows.length, "row")}{" "}
          in {formatElapsed(result.elapsedMs)}
          {sort ? " · sorted loaded" : ""}
        </span>
        {sqlChanged && onRerun && (
          <Button type="button" size="xs" variant="outline" onClick={onRerun} className="h-5 px-2 text-[11px]">
            SQL changed · Run again
          </Button>
        )}
        {columnFilter && (
          <span className="inline-flex items-center gap-1 rounded-full border bg-accent px-2 py-0.5 font-mono text-[11px] text-foreground">
            <span>
              {columnFilter.columnName} = {String(columnFilter.value)}
            </span>
            <button
              type="button"
              aria-label={`Remove ${columnFilter.columnName} filter`}
              onClick={() => setColumnFilter(null)}
              className="rounded-full hover:text-destructive-foreground"
            >
              <X className="size-3" />
            </button>
          </span>
        )}
        {result.rows.length > 0 && (
          <Input
            type="search"
            aria-label="Search loaded rows"
            placeholder="Search loaded rows…"
            value={filterText}
            onChange={(event) => setFilterText(event.target.value)}
            className="h-6 w-44 text-[11px]"
          />
        )}
        {exportError && <span className="ml-2 truncate text-destructive-foreground">{exportError}</span>}
        {result.rows.length > 0 && (
          <span className="ml-auto flex shrink-0 gap-1.5">
            <Button variant="ghost" size="xs" onClick={copyVisible} title="Copy visible rows, tab separated">
              <Copy />
              {copied ? "Copied" : isFiltered ? `Copy ${rows.length}` : "Copy"}
            </Button>
            <Button
              variant="ghost"
              size="xs"
              onClick={exportVisibleCsv}
              title="Save visible rows as CSV"
            >
              <Download />
              {isFiltered ? `Export ${rows.length}` : "Export CSV"}
            </Button>
          </span>
        )}
      </div>
      <p role="status" className={`shrink-0 border-b px-4 py-1 text-[11px] ${result.indexingUncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
        {result.coverage}
      </p>
      {result.rows.length === 0 ? (
        <NoRows incomplete={result.indexingUncertain} />
      ) : rows.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center">
          <p className="text-[13px]">No matching rows</p>
          <Button
            size="xs"
            variant="outline"
            onClick={() => {
              setFilterText("");
              setColumnFilter(null);
            }}
          >
            Clear filters
          </Button>
        </div>
      ) : (
        <DataTable
          label="SQL results"
          rows={rows}
          columns={columns}
          rowKey={(row) => String(row.index)}
          selectedKey={selected === null ? null : String(selected)}
          onSelect={(row) => setSelected(row.index)}
          onContextMenu={openMenu}
          animateArrival
        />
      )}
      {selectedRow && (
        <RowDetail
          columns={result.columns}
          values={selectedRow.values}
          onFilterColumn={(columnIndex, columnName, value) => setColumnFilter({ columnIndex, columnName, value })}
          onOpenUrl={
            research
              ? (url, newResearch) => research.openBrowse(url, { autoFetch: false, newResearch })
              : undefined
          }
          onClose={() => setSelected(null)}
        />
      )}
    </>
  );
}

function NoRows({ incomplete }: { incomplete: boolean }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
      <p className="text-[13px]">No rows</p>
      <p className="max-w-sm text-xs text-muted-foreground">
        {incomplete ? "Check coverage before ruling out a match." : "No matches in the rows covered by this SQL."}
      </p>
    </div>
  );
}

function RowDetail({
  columns,
  values,
  onFilterColumn,
  onOpenUrl,
  onClose,
}: {
  columns: string[];
  values: Value[];
  onFilterColumn: (columnIndex: number, columnName: string, value: Value) => void;
  onOpenUrl?: (url: string, newResearch?: boolean) => void;
  onClose: () => void;
}) {
  return (
    <section aria-label="Selected row" className="relative max-h-[40%] shrink-0 overflow-auto border-t bg-panel px-4 py-3">
      <Button variant="ghost" size="icon-xs" onClick={onClose} className="absolute top-2 right-2" aria-label="Close" title="Close">
        <X />
      </Button>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 pr-8 text-xs">
        {columns.map((column, index) => {
          const val = values[index];
          return (
            <div key={`${index}:${column}`} className="contents">
              <dt className="font-mono text-muted-foreground">{column}</dt>
              <dd className="flex min-w-0 items-start gap-1.5 font-mono [overflow-wrap:anywhere] whitespace-pre-wrap select-text">
                <span className="min-w-0 flex-1">
                  {onOpenUrl && isHttpUrl(val) ? (
                    <button
                      type="button"
                      onClick={(event) => onOpenUrl(val, event.metaKey || event.ctrlKey)}
                      className="text-left underline decoration-muted-foreground/40 underline-offset-2 hover:text-primary hover:decoration-primary"
                    >
                      {val}
                    </button>
                  ) : val === null ? (
                    <span className="text-muted-foreground">null</span>
                  ) : (
                    String(val)
                  )}
                </span>
                {val !== null && (
                  <>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={`Filter by ${column} = ${String(val)}`}
                      title={`Filter loaded rows to ${column} = ${String(val)}`}
                      onClick={() => onFilterColumn(index, column, val)}
                      className="size-5 shrink-0 text-muted-foreground hover:text-foreground"
                    >
                      <Filter className="size-3" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={`Copy ${column}`}
                      title={`Copy ${column}`}
                      onClick={() => copyText(String(val))}
                      className="size-5 shrink-0 text-muted-foreground hover:text-foreground"
                    >
                      <Copy className="size-3" />
                    </Button>
                  </>
                )}
              </dd>
            </div>
          );
        })}
      </dl>
    </section>
  );
}

function Cell({ value }: { value: Value }) {
  if (value === null) return <span className="text-muted-foreground">null</span>;
  return String(value);
}
