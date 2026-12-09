import { Play, Square } from "lucide-react";
import { useRef } from "react";
import { queryDraft } from "@/app/session";
import type { CodeEditorHandle } from "@/components/code-editor";
import { EmptyState, Inspector, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import type { TableInfo } from "@/lib/control";
import { shortcut } from "@/lib/native";
import { useStore } from "@/lib/store";
import { useTables } from "./queries";
import { QueryProgress } from "./query-progress";
import { ResultsTable } from "./results-table";
import { cancelQuery, queryRun, runQuery } from "./run";
import { SqlEditor } from "./sql-editor";
import { previewQuery, starterQueries } from "./sql-templates";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];

export function QueryScreen() {
  const sql = useStore(queryDraft) ?? starterQueries[0].sql;
  const run = useStore(queryRun);
  const editor = useRef<CodeEditorHandle>(null);
  const tables = useTables().data;

  const pickStarter = (starter: string) => {
    queryDraft.set(starter);
    editor.current?.focus();
  };

  return (
    <Screen
      title="Query"
      subtitle="Read-only SQL over everything the network holds"
      actions={
        run.status === "running" ? (
          <Button variant="outline" size="sm" onClick={cancelQuery}>
            <Square />
            Cancel
            <Kbd>esc</Kbd>
          </Button>
        ) : (
          <Button size="sm" onClick={() => runQuery(sql)} disabled={sql.trim() === ""}>
            <Play />
            Run
            <Kbd>{shortcut("↩")}</Kbd>
          </Button>
        )
      }
      inspector={
        <Inspector>
          <TableBrowser
            onPreview={(table) => queryDraft.set(previewQuery(table.name))}
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      }
    >
      <SqlEditor ref={editor} value={sql} onChange={queryDraft.set} onRun={() => runQuery(sql)} tables={tables ?? NO_TABLES} />
      {run.status === "running" ? (
        <QueryProgress startedAt={run.startedAt} onCancel={cancelQuery} />
      ) : run.status === "failed" ? (
        <EmptyState className="text-destructive-foreground">{run.message}</EmptyState>
      ) : run.status === "done" ? (
        <ResultsTable key={run.id} result={run.result} />
      ) : (
        <Starters onPick={pickStarter} />
      )}
    </Screen>
  );
}

function Starters({ onPick }: { onPick: (sql: string) => void }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-4 p-8">
      <p className="text-xs text-muted-foreground">Press {shortcut("↩")} to run the query, or start from one of these</p>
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
