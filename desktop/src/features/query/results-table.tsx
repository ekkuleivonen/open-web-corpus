import { Copy, Download, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { Button } from "@/components/ui/button";
import type { QueryResult, Value } from "@/lib/control";
import { toCsv, toTsv, tsvRow } from "@/lib/csv";
import { copyText, exportCsv, showContextMenu } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";

type ResultRow = { index: number; values: Value[] };

const COPIED_MS = 1500;

function coverage(pending: QueryResult["localIndexPending"]) {
  if (pending == null) return "Index coverage unknown.";
  return pending ? "Indexing is pending. Results may be incomplete." : "Network coverage not checked.";
}

export function ResultsTable({ result }: { result: QueryResult }) {
  const [selected, setSelected] = useState<number | null>(null);
  const [copied, setCopied] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const copiedTimer = useRef<number | undefined>(undefined);

  useEffect(() => () => window.clearTimeout(copiedTimer.current), []);

  const rows = useMemo<ResultRow[]>(() => result.rows.map((values, index) => ({ index, values })), [result]);
  const columns = useMemo<Column<ResultRow>[]>(
    () =>
      result.columns.map((name, columnIndex) => ({
        key: `${columnIndex}:${name}`,
        header: name,
        align: result.rows.some((row) => typeof row[columnIndex] === "number") ? "right" : undefined,
        className: "font-mono max-w-[48ch]",
        cell: (row) => <Cell value={row.values[columnIndex]} />,
      })),
    [result],
  );
  const selectedRow = selected === null ? null : rows[selected];

  function copyAll() {
    copyText(toTsv(result.columns, result.rows));
    setCopied(true);
    window.clearTimeout(copiedTimer.current);
    copiedTimer.current = window.setTimeout(() => setCopied(false), COPIED_MS);
  }

  function exportAll() {
    setExportError(null);
    exportCsv("owc-query.csv", toCsv(result.columns, result.rows)).catch((error: unknown) =>
      setExportError(error instanceof Error ? error.message : String(error)),
    );
  }

  function openMenu(row: ResultRow) {
    void showContextMenu([
      { label: "Copy row", action: () => copyText(tsvRow(row.values)) },
      { label: "Copy all rows", action: copyAll },
    ]);
  }

  return (
    <>
      <div className="flex h-8 shrink-0 items-center gap-1 border-b pr-2 pl-4 text-[11px] text-muted-foreground">
        <span className="tabular-nums">
          {count(result.rows.length, "row")} in {(result.elapsedMs / 1000).toFixed(1)} s
        </span>
        {exportError && <span className="ml-3 truncate text-destructive-foreground">{exportError}</span>}
        {result.rows.length > 0 && (
          <span className="ml-auto flex gap-1">
            <Button variant="ghost" size="xs" onClick={copyAll} title="Copy all rows, tab separated">
              <Copy />
              {copied ? "Copied" : "Copy"}
            </Button>
            <Button
              variant="ghost"
              size="xs"
              onClick={exportAll}
              title="Save as a CSV file. Text that a spreadsheet would run as a formula starts with '"
            >
              <Download />
              Export CSV
            </Button>
          </span>
        )}
      </div>
      <p className="shrink-0 border-b px-4 py-1 text-xs text-muted-foreground">
        Local rows only. {coverage(result.localIndexPending)}
      </p>
      {result.rows.length === 0 ? (
        <NoRows />
      ) : (
        <DataTable
          label="Query results"
          rows={rows}
          columns={columns}
          rowKey={(row) => String(row.index)}
          selectedKey={selected === null ? null : String(selected)}
          onSelect={(row) => setSelected(row.index)}
          onContextMenu={openMenu}
          animateArrival
        />
      )}
      {selectedRow && <RowDetail columns={result.columns} values={selectedRow.values} onClose={() => setSelected(null)} />}
    </>
  );
}

function NoRows() {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
      <p className="text-[13px]">No rows</p>
      <p className="max-w-sm text-xs text-muted-foreground">
        No matches in the rows available on this peer when the query ran.
      </p>
    </div>
  );
}

function RowDetail({ columns, values, onClose }: { columns: string[]; values: Value[]; onClose: () => void }) {
  return (
    <section aria-label="Selected row" className="relative max-h-[40%] shrink-0 overflow-auto border-t bg-panel px-4 py-3">
      <Button variant="ghost" size="icon-xs" onClick={onClose} className="absolute top-2 right-2" aria-label="Close" title="Close">
        <X />
      </Button>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 pr-8 text-xs">
        {columns.map((column, index) => (
          <div key={`${index}:${column}`} className="contents">
            <dt className="font-mono text-muted-foreground">{column}</dt>
            <dd className="min-w-0 font-mono [overflow-wrap:anywhere] whitespace-pre-wrap select-text">
              <Cell value={values[index]} />
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

function Cell({ value }: { value: Value }) {
  if (value === null) return <span className="text-muted-foreground">null</span>;
  if (typeof value === "number") return formatNumber(value);
  return String(value);
}
