import { Copy, Download, Plus, X } from "lucide-react";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { Button } from "@/components/ui/button";
import { setNewCrawlOpen } from "@/features/crawls/new-crawl-dialog";
import type { QueryResult, Value } from "@/lib/control";
import { toDelimited } from "@/lib/csv";
import { copyText, saveTextFile, showContextMenu } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";

type ResultRow = { index: number; values: Value[] };

export function ResultsTable({ result }: { result: QueryResult }) {
  const [selected, setSelected] = useState<number | null>(null);
  const [copied, setCopied] = useState(false);
  const rows: ResultRow[] = result.rows.map((values, index) => ({ index, values }));
  const selectedRow = selected === null ? null : rows[selected];
  const columns: Column<ResultRow>[] = result.columns.map((name, columnIndex) => ({
    key: name,
    header: name,
    align: result.rows.some((row) => typeof row[columnIndex] === "number") ? "right" : undefined,
    className: "font-mono max-w-[48ch]",
    cell: (row) => <Cell value={row.values[columnIndex]} />,
  }));

  function copyAll() {
    copyText(toDelimited(result.columns, result.rows, "\t"));
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  }

  function openMenu(row: ResultRow) {
    void showContextMenu([
      { label: "Copy row", action: () => copyText(toDelimited(result.columns, [row.values], "\t").split("\n")[1]) },
      { label: "Copy all rows", action: copyAll },
    ]);
  }

  return (
    <>
      <div className="flex h-8 shrink-0 items-center gap-1 border-b pr-2 pl-4 text-[11px] text-muted-foreground">
        <span className="tabular-nums">
          {count(result.rows.length, "row")} in {(result.elapsedMs / 1000).toFixed(1)} s
        </span>
        {result.rows.length > 0 && (
          <span className="ml-auto flex gap-1">
            <Button variant="ghost" size="xs" onClick={copyAll} title="Copy all rows, tab separated">
              <Copy />
              {copied ? "Copied" : "Copy"}
            </Button>
            <Button
              variant="ghost"
              size="xs"
              onClick={() => void saveTextFile("owc-query.csv", toDelimited(result.columns, result.rows, ","))}
            >
              <Download />
              Export CSV
            </Button>
          </span>
        )}
      </div>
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
        Zero rows describes the corpus, not the web. If a site is missing or stale, ask the network to crawl it.
      </p>
      <Button variant="outline" size="sm" onClick={() => setNewCrawlOpen(true)}>
        <Plus />
        Request a crawl
      </Button>
    </div>
  );
}

function RowDetail({ columns, values, onClose }: { columns: string[]; values: Value[]; onClose: () => void }) {
  return (
    <section className="relative max-h-[40%] shrink-0 overflow-auto border-t bg-panel px-4 py-3">
      <Button variant="ghost" size="icon-xs" onClick={onClose} className="absolute top-2 right-2" title="Close">
        <X />
      </Button>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 pr-8 text-xs">
        {columns.map((column, index) => (
          <div key={column} className="contents">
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
