import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import type { QueryResult, Value } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";

const numberFormat = new Intl.NumberFormat("en");

type ResultRow = { index: number; values: Value[] };

export function ResultsTable({ result }: { result: QueryResult }) {
  const [selected, setSelected] = useState<string | null>(null);
  const rows: ResultRow[] = result.rows.map((values, index) => ({ index, values }));
  const columns: Column<ResultRow>[] = result.columns.map((name, columnIndex) => ({
    key: name,
    header: name,
    align: result.rows.some((row) => typeof row[columnIndex] === "number") ? "right" : undefined,
    className: "font-mono",
    cell: (row) => format(row.values[columnIndex]),
  }));

  function openMenu(row: ResultRow) {
    void showContextMenu([
      { label: "Copy Row", action: () => copyText(row.values.map(String).join("\t")) },
      {
        label: "Copy All Rows",
        action: () => copyText([result.columns, ...result.rows].map((values) => values.map(String).join("\t")).join("\n")),
      },
    ]);
  }

  return (
    <>
      <div className="flex h-7 shrink-0 items-center border-b px-4 text-[11px] text-muted-foreground">
        {numberFormat.format(result.rows.length)} {result.rows.length === 1 ? "row" : "rows"} in{" "}
        {(result.elapsedMs / 1000).toFixed(1)} s
      </div>
      <DataTable
        label="Query results"
        rows={rows}
        columns={columns}
        rowKey={(row) => String(row.index)}
        selectedKey={selected}
        onSelect={(row) => setSelected(String(row.index))}
        onContextMenu={openMenu}
        animateArrival
      />
    </>
  );
}

function format(value: Value) {
  if (value === null) return <span className="text-muted-foreground">null</span>;
  if (typeof value === "number") return numberFormat.format(value);
  return String(value);
}
