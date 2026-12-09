import { useState } from "react";
import { Notice, Page } from "@/components/layout/page";
import { useRunSql } from "./queries";
import { ResultsTable } from "./results-table";
import { SqlEditor } from "./sql-editor";
import { TableBrowser } from "./table-browser";

const FIRST_QUERY = "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 5";

export function QueryScreen() {
  const [sql, setSql] = useState(FIRST_QUERY);
  const run = useRunSql();

  return (
    <Page title="Query" description="Read-only SQL over everything the network holds" sampleData>
      <div className="flex h-full min-h-0">
        <div className="min-w-0 flex-1 space-y-5 overflow-auto p-5">
          <SqlEditor value={sql} onChange={setSql} onRun={() => run.mutate(sql)} running={run.isPending} />
          {run.isError ? (
            <Notice>{String(run.error)}</Notice>
          ) : run.data ? (
            <ResultsTable result={run.data} />
          ) : (
            <Notice>Run a query to see rows here. Zero rows describes the corpus, not the web.</Notice>
          )}
        </div>
        <aside className="w-60 shrink-0 overflow-auto border-l">
          <TableBrowser onPick={(table) => setSql(`SELECT *\nFROM ${table.name}\nLIMIT 100`)} />
        </aside>
      </div>
    </Page>
  );
}
