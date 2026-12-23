import { Link } from "@tanstack/react-router";
import { AlignLeft, ArrowLeft, BookOpen, Compass, Layers, Play, Square, SquareTerminal } from "lucide-react";
import { useRef, useState } from "react";
import { queryDraft, selectedViewName } from "@/app/session";
import { useOptionalTabs } from "@/app/tabs";
import { DEFAULT_SQL, type SqlTab } from "@/app/tabs-state";
import type { CodeEditorHandle } from "@/components/code-editor";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Inspector, InspectorButton } from "@/components/layout/screen";
import { useStartPageCorpus } from "@/components/start-page-corpus";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Kbd } from "@/components/ui/kbd";
import { buildSqlContextChip } from "@/features/agent/state";
import { useViews } from "@/features/views/queries";
import { SaveViewDialog } from "@/features/views/save-view-dialog";
import type { TableInfo, ViewInfo } from "@/lib/control";
import { shortcut } from "@/lib/native";
import { formatSql } from "@/lib/sql";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { useTables } from "./queries";
import { QueryProgress } from "./query-progress";
import { ResultsTable } from "./results-table";
import { cancelQuery, clearQuery, queryRun, runQuery } from "./run";
import { SqlEditor } from "./sql-editor";
import { buildStarterQueries, previewQuery } from "./sql-templates";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];
const NO_VIEWS: ViewInfo[] = [];

export type QueryScreenProps = {
  tab?: SqlTab;
  onSqlChange?: (sql: string) => void;
  onRun?: () => void;
  onCancel?: () => void;
  onClear?: () => void;
  onToggleInspector?: () => void;
  onSwitchToBrowse?: () => void;
  onSwitchToAgent?: () => void;
};

export function QueryScreen({
  tab,
  onSqlChange,
  onRun,
  onCancel,
  onClear,
  onToggleInspector,
  onSwitchToBrowse,
  onSwitchToAgent,
}: QueryScreenProps = {}) {
  const tabs = useOptionalTabs();
  const draft = useStore(queryDraft);
  const sharedRun = useStore(queryRun);
  const [localOpen, setLocalOpen] = useState(true);
  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [hasSelection, setHasSelection] = useState(false);
  const [executedSql, setExecutedSql] = useState<string | null>(null);
  const editor = useRef<CodeEditorHandle>(null);
  const tables = useTables().data;
  const viewScope = tabs?.scope ?? draft?.scope ?? null;
  const viewsQuery = useViews(viewScope);
  const views = viewsQuery.data ?? NO_VIEWS;

  const sql = tab ? tab.sql : (draft?.sql ?? DEFAULT_SQL);
  const run = tab ? tab.run : sharedRun;
  const open = tab ? tab.inspectorOpen : localOpen;
  const isPrefilled = sql.trim() !== "" && (Boolean(tab?.prefilled) || sql !== DEFAULT_SQL);

  const switchToBrowse =
    tab?.fromStartPage && run.status === "idle"
      ? (onSwitchToBrowse ?? (tabs ? () => tabs.convertSqlTabToBrowse(tab.id) : undefined))
      : undefined;

  const switchToAgent =
    tab?.fromStartPage && run.status === "idle"
      ? (onSwitchToAgent ?? (tabs ? () => tabs.convertSqlTabToAgent(tab.id) : undefined))
      : undefined;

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
    const selected = editor.current?.getSelection?.().trim();
    if (selected) {
      setExecutedSql(selected);
      if (tabs && tab) {
        tabs.runSql(tab.id, selected);
      } else {
        runQuery(selected, draft?.scope);
      }
      return;
    }
    setExecutedSql(sql);
    if (onRun) {
      onRun();
    } else {
      runQuery(sql, draft?.scope);
    }
  };

  const openOrRunPreview = (previewSql: string) => {
    const hasUnsavedWork = run.status !== "idle" || (sql.trim() !== "" && sql !== DEFAULT_SQL);
    if (tabs && hasUnsavedWork) {
      const nextId = tabs.openSqlTab(previewSql);
      tabs.runSql(nextId, previewSql);
      return;
    }
    pickStarter(previewSql, true);
  };

  const askAgent = () => {
    if (!tabs) return;
    const summary =
      run.status === "done"
        ? `${count(run.result.rows.length, "row")} · ${run.result.coverage}`
        : null;
    const error = run.status === "failed" ? run.message : null;
    tabs.openAgentTab({
      contexts: [
        buildSqlContextChip({
          sql,
          summary,
          error,
          idSuffix: tab?.id,
        }),
      ],
    });
  };

  const cancel = () => {
    if (onCancel) {
      onCancel();
    } else {
      cancelQuery();
    }
  };

  const clear = () => {
    if (onClear) {
      onClear();
    } else {
      clearQuery();
    }
  };

  const pickStarter = (starter: string, runImmediately = false) => {
    clear();
    if (onSqlChange) {
      onSqlChange(starter);
    } else {
      queryDraft.set({ sql: starter });
    }
    if (runImmediately) {
      setExecutedSql(starter);
      if (tabs && tab) {
        tabs.runSql(tab.id, starter);
      } else {
        runQuery(starter, draft?.scope);
      }
      return;
    }
    editor.current?.focus();
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div role="toolbar" aria-label="SQL toolbar" className="flex h-10 shrink-0 items-center gap-3 border-b px-4">
        {switchToBrowse && (
          <div role="group" aria-label="New tab mode" className="inline-flex shrink-0 rounded-md border bg-accent p-0.5">
            <Button type="button" size="xs" variant="segment" aria-pressed={false} onClick={switchToBrowse}>
              <Compass className="size-3.5" />
              Browse
            </Button>
            <Button
              type="button"
              size="xs"
              variant="segment"
              aria-pressed={true}
              onClick={() => editor.current?.focus()}
            >
              <SquareTerminal className="size-3.5" />
              SQL
            </Button>
            {switchToAgent && (
              <Button type="button" size="xs" variant="segment" aria-pressed={false} onClick={switchToAgent}>
                <AgentIcon className="size-3.5" />
                Agent
              </Button>
            )}
          </div>
        )}
        <p className="min-w-0 truncate text-xs text-muted-foreground">Read-only SQL across the network</p>
        <div className="ml-auto flex shrink-0 items-center gap-2">
          {!tabs && !tab && draft?.from && (
            <Button variant="outline" size="sm" asChild>
              <Link to={draft.from === "/crawls" ? "/crawls" : draft.from === "/views" ? "/views" : "/browse"}>
                <ArrowLeft />
                Back to {draft.from === "/crawls" ? "Crawls" : draft.from === "/views" ? "Views" : "Browse"}
              </Link>
            </Button>
          )}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button type="button" variant="ghost" size="sm" title="Starter SQL examples">
                <BookOpen />
                Examples
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-60">
              {buildStarterQueries().map((starter) => (
                <DropdownMenuItem key={starter.title} onSelect={() => openOrRunPreview(starter.sql)}>
                  <span className="truncate">{starter.title}</span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={sql.trim() === ""}
            title="Format SQL"
            onClick={() => setSql(formatSql(sql))}
          >
            <AlignLeft />
            Format
          </Button>
          {viewScope && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={sql.trim() === ""}
              onClick={() => setSaveDialogOpen(true)}
            >
              <Layers />
              Save as view
            </Button>
          )}
          {tabs && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={sql.trim() === ""}
              onClick={askAgent}
            >
              <AgentIcon />
              Ask Agent
            </Button>
          )}
          {(run.status === "done" || run.status === "failed") && (
            <Button variant="ghost" size="sm" onClick={clear}>
              Clear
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
              {hasSelection ? "Run selection" : "Run"}
              <Kbd>{shortcut("↩")}</Kbd>
            </Button>
          )}
          <InspectorButton label="tables" open={open} toggle={toggleInspector} />
        </div>
      </div>

      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">
          <SqlEditor
            ref={editor}
            value={sql}
            onChange={setSql}
            onRun={submit}
            onSelectionChange={setHasSelection}
            tables={tables ?? NO_TABLES}
            views={views}
          />
          {run.status === "running" ? (
            <QueryProgress startedAt={run.startedAt} onCancel={cancel} />
          ) : run.status === "failed" ? (
            <div role="alert" className="overflow-auto border-b bg-panel px-4 py-3 text-xs">
              <p className="font-medium text-destructive-foreground">SQL failed</p>
              <p className="my-2 font-mono wrap-anywhere whitespace-pre-wrap select-text">{run.message}</p>
              <div className="flex flex-wrap gap-2">
                {tabs && (
                  <Button size="xs" onClick={askAgent}>
                    <AgentIcon />
                    Ask Agent to fix
                  </Button>
                )}
                <Button size="xs" variant="outline" onClick={() => editor.current?.focus()}>
                  Edit SQL
                </Button>
              </div>
            </div>
          ) : run.status === "done" ? (
            <ResultsTable
              key={run.id}
              result={run.result}
              sql={executedSql ?? sql}
              sqlChanged={executedSql !== null && executedSql.trim() !== sql.trim()}
              onRerun={submit}
            />
          ) : isPrefilled ? (
            <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-auto p-4">
              <p className="text-xs text-muted-foreground">
                Press <Kbd>{shortcut("↩")}</Kbd> or click Run to execute this SQL.
              </p>
            </div>
          ) : (
            <Starters scope={viewScope} onPick={(next) => pickStarter(next, true)} />
          )}
        </div>

        <Inspector open={open}>
          <TableBrowser
            views={views}
            viewsError={viewsQuery.error}
            onPreview={(table) => openOrRunPreview(previewQuery(table.name))}
            onPreviewView={(view) => openOrRunPreview(previewQuery(`views.${view.name}`))}
            onInspectView={
              tabs
                ? (view) => {
                    selectedViewName.set(view.name);
                    tabs.openUtilityTab("views");
                  }
                : undefined
            }
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      </div>

      {viewScope && saveDialogOpen && (
        <SaveViewDialog
          open={saveDialogOpen}
          scope={viewScope}
          initialSql={sql}
          onClose={() => setSaveDialogOpen(false)}
        />
      )}
    </div>
  );
}

function Starters({
  scope,
  onPick,
}: {
  scope: import("@/lib/control").Scope | null;
  onPick: (sql: string) => void;
}) {
  if (scope) {
    return <CorpusStarters scope={scope} onPick={onPick} />;
  }
  return <StarterList starters={buildStarterQueries()} onPick={onPick} />;
}

function CorpusStarters({
  scope,
  onPick,
}: {
  scope: import("@/lib/control").Scope;
  onPick: (sql: string) => void;
}) {
  const corpus = useStartPageCorpus(scope, true);
  return <StarterList starters={buildStarterQueries(corpus.hosts?.sites[0]?.site)} onPick={onPick} />;
}

function StarterList({
  starters,
  onPick,
}: {
  starters: ReturnType<typeof buildStarterQueries>;
  onPick: (sql: string) => void;
}) {
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-auto p-4">
      <p className="text-xs text-muted-foreground">
        Press {shortcut("↩")} to run, or pick one to see results
      </p>
      <ul className="grid w-full grid-cols-[repeat(auto-fit,minmax(min(100%,16rem),1fr))] gap-2">
        {starters.map((starter) => (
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
