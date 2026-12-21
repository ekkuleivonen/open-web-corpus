import { Link } from "@tanstack/react-router";
import { ArrowLeft, Play, Square } from "lucide-react";
import { useRef, useState } from "react";
import { queryDraft } from "@/app/session";
import { useOptionalTabs } from "@/app/tabs";
import type { SqlTab } from "@/app/tabs-state";
import type { CodeEditorHandle } from "@/components/code-editor";
import { Inspector, InspectorButton, Screen } from "@/components/layout/screen";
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

export type QueryScreenProps = {
  tab?: SqlTab;
  onSqlChange?: (sql: string) => void;
  onRun?: () => void;
  onCancel?: () => void;
  onClear?: () => void;
  onToggleInspector?: () => void;
};

export function QueryScreen({
  tab,
  onSqlChange,
  onRun,
  onCancel,
  onClear,
  onToggleInspector,
}: QueryScreenProps = {}) {
  const tabs = useOptionalTabs();
  const draft = useStore(queryDraft);
  const sharedRun = useStore(queryRun);
  const [localOpen, setLocalOpen] = useState(true);
  const editor = useRef<CodeEditorHandle>(null);
  const tables = useTables().data;

  const sql = tab ? tab.sql : (draft?.sql ?? starterQueries[0].sql);
  const run = tab ? tab.run : sharedRun;
  const open = tab ? tab.inspectorOpen : localOpen;

  const toggleInspector = () => {
    if (onToggleInspector) {
      onToggleInspector();
    } else {
      setLocalOpen((value) => !value);
    }
  };

  const setSql = (next: string) => {
    if (onSqlChange) {
      onSqlChange(next);
    } else {
      queryDraft.set({ ...draft, sql: next });
    }
  };

  const submit = () => {
    if (onRun) {
      onRun();
    } else {
      runQuery(sql, draft?.scope);
    }
  };

  const cancel = () => {
    if (onCancel) {
      onCancel();
    } else {
      cancelQuery();
    }
  };

  const pickStarter = (starter: string) => {
    if (onClear) {
      onClear();
    } else {
      clearQuery();
    }
    if (onSqlChange) {
      onSqlChange(starter);
    } else {
      queryDraft.set({ sql: starter });
    }
    editor.current?.focus();
  };

  return (
    <Screen
      title="SQL"
      subtitle="Read-only SQL over indexed data on this network"
      actions={
        <>
          <InspectorButton label="tables" open={open} toggle={toggleInspector} />
          {!tabs && !tab && draft?.from && (
            <Button variant="outline" size="sm" asChild>
              <Link to={draft.from === "/crawls" ? "/crawls" : "/browse"}>
                <ArrowLeft />
                Back to {draft.from === "/crawls" ? "Crawls" : "Browse"}
              </Link>
            </Button>
          )}
          {run.status === "running" ? (
            <Button variant="outline" size="sm" onClick={cancel}>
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
        <Inspector open={open}>
          <TableBrowser
            onPreview={(table) => pickStarter(previewQuery(table.name))}
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      }
    >
      <SqlEditor ref={editor} value={sql} onChange={setSql} onRun={submit} tables={tables ?? NO_TABLES} />
      {run.status === "running" ? (
        <QueryProgress startedAt={run.startedAt} onCancel={cancel} />
      ) : run.status === "failed" ? (
        <div role="alert" className="overflow-auto border-b bg-panel px-4 py-3 text-xs">
          <p className="font-medium text-destructive-foreground">Query failed</p>
          <p className="my-2 font-mono wrap-anywhere whitespace-pre-wrap select-text">{run.message}</p>
          <Button size="xs" variant="outline" onClick={() => editor.current?.focus()}>Edit SQL</Button>
        </div>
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
    <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-auto p-4">
      <p className="text-xs text-muted-foreground">Press {shortcut("↩")} to run the query, or start from one of these</p>
      <ul className="grid w-full grid-cols-[repeat(auto-fit,minmax(min(100%,16rem),1fr))] gap-2">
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
