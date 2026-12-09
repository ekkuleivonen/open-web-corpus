import { useNavigate, useSearch } from "@tanstack/react-router";
import { Play, Square } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { CodeEditorHandle } from "@/components/code-editor";
import { EmptyState, Inspector, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import type { TableInfo } from "@/lib/control";
import { useRunSql, useTables } from "./queries";
import { QueryProgress } from "./query-progress";
import { ResultsTable } from "./results-table";
import { SqlEditor } from "./sql-editor";
import { previewQuery, starterQueries } from "./sql-templates";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];

export function QueryScreen() {
  const search = useSearch({ from: "/" });
  const navigate = useNavigate();
  const [sql, setSql] = useState(search.sql ?? starterQueries[0].sql);
  const editor = useRef<CodeEditorHandle>(null);
  const run = useRunSql();
  const tables = useTables().data;

  useEffect(() => {
    if (search.sql === undefined) return;
    setSql(search.sql);
    void navigate({ to: "/", search: {}, replace: true });
  }, [search.sql, navigate]);

  const runQuery = () => {
    if (sql.trim() !== "") run.mutate(sql);
  };

  const pickStarter = (starter: string) => {
    setSql(starter);
    editor.current?.focus();
  };

  return (
    <Screen
      title="Query"
      subtitle="Read-only SQL over everything the network holds"
      actions={
        run.isPending ? (
          <Button variant="outline" size="sm" onClick={run.reset}>
            <Square />
            Cancel
            <Kbd>esc</Kbd>
          </Button>
        ) : (
          <Button size="sm" onClick={runQuery} disabled={sql.trim() === ""}>
            <Play />
            Run
            <Kbd>⌘↩</Kbd>
          </Button>
        )
      }
      inspector={
        <Inspector>
          <TableBrowser
            onPreview={(table) => setSql(previewQuery(table.name))}
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      }
    >
      <SqlEditor ref={editor} value={sql} onChange={setSql} onRun={runQuery} tables={tables ?? NO_TABLES} />
      {run.isPending ? (
        <QueryProgress startedAt={run.submittedAt} onCancel={run.reset} />
      ) : run.isError ? (
        <EmptyState className="text-destructive-foreground">{String(run.error)}</EmptyState>
      ) : run.data ? (
        <ResultsTable result={run.data} />
      ) : (
        <Starters onPick={pickStarter} />
      )}
    </Screen>
  );
}

function Starters({ onPick }: { onPick: (sql: string) => void }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-4 p-8">
      <p className="text-xs text-muted-foreground">Press ⌘↩ to run the query, or start from one of these</p>
      <ul className="grid w-full max-w-xl grid-cols-2 gap-2">
        {starterQueries.map((starter) => (
          <li key={starter.title}>
            <button
              type="button"
              onClick={() => onPick(starter.sql)}
              className="flex w-full flex-col gap-0.5 rounded-lg border px-3 py-2.5 text-left hover:bg-foreground/4"
            >
              <span className="text-xs font-medium">{starter.title}</span>
              <span className="text-[11px] text-muted-foreground">{starter.detail}</span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
