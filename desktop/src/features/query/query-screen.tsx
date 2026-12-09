import { Play } from "lucide-react";
import { useState } from "react";
import { QueryProgress } from "./query-progress";
import { EmptyState, Inspector, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import type { TableInfo } from "@/lib/control";
import { useRunSql, useTables } from "./queries";
import { ResultsTable } from "./results-table";
import { SqlEditor } from "./sql-editor";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];

const FIRST_QUERY = "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 5";

export function QueryScreen() {
  const [sql, setSql] = useState(FIRST_QUERY);
  const run = useRunSql();
  const tables = useTables().data;
  const runQuery = () => {
    if (sql.trim() !== "") run.mutate(sql);
  };

  return (
    <Screen
      title="Query"
      subtitle="Read-only SQL over everything the network holds"
      actions={
        <Button size="sm" onClick={runQuery} disabled={run.isPending || sql.trim() === ""} title="Run (⌘↩)">
          <Play />
          Run
        </Button>
      }
      inspector={
        <Inspector>
          <TableBrowser onPick={(table) => setSql(`SELECT *\nFROM ${table.name}\nLIMIT 100`)} />
        </Inspector>
      }
    >
      <SqlEditor value={sql} onChange={setSql} onRun={runQuery} tables={tables ?? NO_TABLES} />
      {run.isPending ? (
        <QueryProgress startedAt={run.submittedAt} onCancel={run.reset} />
      ) : run.isError ? (
        <EmptyState className="text-destructive-foreground">{String(run.error)}</EmptyState>
      ) : run.data ? (
        <ResultsTable result={run.data} />
      ) : (
        <EmptyState>Press ⌘↩ to run the query. Zero rows describes the corpus, not the web.</EmptyState>
      )}
    </Screen>
  );
}
