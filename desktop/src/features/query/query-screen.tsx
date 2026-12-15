import { Link } from "@tanstack/react-router";
import { ArrowLeft, Play, Square } from "lucide-react";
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
import { cancelQuery, clearQuery, queryRun, runQuery } from "./run";
import { SqlEditor } from "./sql-editor";
import { previewQuery, starterQueries } from "./sql-templates";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];

export function QueryScreen() {
  const draft = useStore(queryDraft);
  const sql = draft?.sql ?? starterQueries[0].sql;
  const run = useStore(queryRun);
  const editor = useRef<CodeEditorHandle>(null);
  const tables = useTables().data;

  const submit = () => runQuery(sql, draft?.scope);
  const pickStarter = (starter: string) => {
    clearQuery();
    queryDraft.set({ sql: starter });
    editor.current?.focus();
  };

  return (
    <Screen
      title="Query"
      subtitle="Read-only SQL over indexed data on this network"
      actions={
        <>
          {draft?.from && <Button variant="ghost" size="sm" asChild>
            <Link to={draft.from}><ArrowLeft />Back to {draft.from === "/explore" ? "Explore" : "Crawls"}</Link>
          </Button>}
          {run.status === "running" ? (
            <Button variant="outline" size="sm" onClick={cancelQuery}>
              <Square />
              Cancel
              <Kbd>esc</Kbd>
            </Button>
          ) : (
            <Button size="sm" onClick={submit} disabled={sql.trim() === ""}>
              <Play />
              Run
              <Kbd>{shortcut("↩")}</Kbd>
            </Button>
          )}
        </>
      }
      inspector={
        <Inspector>
          <TableBrowser
            onPreview={(table) => pickStarter(previewQuery(table.name))}
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      }
    >
      <SqlEditor ref={editor} value={sql} onChange={(sql) => queryDraft.set({ ...draft, sql })} onRun={submit} tables={tables ?? NO_TABLES} />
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
