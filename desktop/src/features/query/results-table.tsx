import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { QueryResult, Value } from "@/lib/control";

const numberFormat = new Intl.NumberFormat("en");

export function ResultsTable({ result }: { result: QueryResult }) {
  return (
    <div className="space-y-2">
      <div className="overflow-hidden rounded-xl border bg-card shadow-xs/5">
        <Table>
          <TableHeader>
            <TableRow>
              {result.columns.map((column) => (
                <TableHead key={column} className="font-mono text-xs">
                  {column}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {result.rows.map((row, rowIndex) => (
              <TableRow key={rowIndex}>
                {row.map((value, columnIndex) => (
                  <TableCell
                    key={columnIndex}
                    className={typeof value === "number" ? "text-right font-mono text-xs tabular-nums" : "font-mono text-xs"}
                  >
                    {format(value)}
                  </TableCell>
                ))}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <p className="text-xs text-muted-foreground">
        {numberFormat.format(result.rows.length)} {result.rows.length === 1 ? "row" : "rows"},{" "}
        {(result.elapsedMs / 1000).toFixed(1)} s
      </p>
    </div>
  );
}

function format(value: Value) {
  if (value === null) return <span className="text-muted-foreground">null</span>;
  if (typeof value === "number") return numberFormat.format(value);
  return String(value);
}
