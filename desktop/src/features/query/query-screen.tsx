import { AlignLeft, BookOpen, History, Layers, Play, Square, TextPen, X } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { useOptionalResearch } from "@/app/research";
import { DEFAULT_SQL, type SqlState } from "@/app/research-state";
import { queryDraft, selectedViewName } from "@/app/session";
import type { CodeEditorHandle } from "@/components/code-editor";
import { Inspector } from "@/components/layout/screen";
import { useStartPageCorpus } from "@/components/start-page-corpus";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Kbd } from "@/components/ui/kbd";
import { useViews } from "@/features/views/queries";
import { SaveViewDialog } from "@/features/views/save-view-dialog";
import type { TableInfo, ViewInfo } from "@/lib/control";
import { shortcut } from "@/lib/native";
import { formatSql } from "@/lib/sql";
import { useStore } from "@/lib/store";
import { SqlFixMessage, SqlFixPanel } from "@/features/query/sql-fix-panel";
import {
  applySqlFix,
  failedTarget,
  type SqlFixTarget,
  selectedTarget,
} from "@/features/query/sql-fix-state";
import { useSqlFix } from "@/features/query/use-sql-fix";
import { useTables } from "./queries";
import { QueryProgress } from "./query-progress";
import { ResultsTable } from "./results-table";
import { cancelQuery, queryRun, runQuery } from "./run";
import { SqlEditor } from "./sql-editor";
import { buildStarterQueries, previewQuery } from "./sql-templates";
import { TableBrowser } from "./table-browser";

const NO_TABLES: TableInfo[] = [];
const NO_VIEWS: ViewInfo[] = [];

export type QueryScreenProps = {
  researchId?: string;
  sqlState?: SqlState;
};

function historyPreview(sql: string): string {
  const compact = sql.replace(/\s+/g, " ").trim();
  return compact.length > 72 ? `${compact.slice(0, 71)}…` : compact;
}

export function QueryScreen({ researchId, sqlState }: QueryScreenProps = {}) {
  const research = useOptionalResearch();
  const draft = useStore(queryDraft);
  const sharedRun = useStore(queryRun);
  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [hasSelection, setHasSelection] = useState(false);
  const [executedSql, setExecutedSql] = useState<string | null>(null);
  const [ranSelection, setRanSelection] = useState<SqlFixTarget | null>(null);
  const editor = useRef<CodeEditorHandle>(null);
  const tables = useTables().data;
  const viewScope = research?.scope ?? draft?.scope ?? null;
  const viewsQuery = useViews(viewScope);
  const views = viewsQuery.data ?? NO_VIEWS;

  const activeSqlState = sqlState ?? research?.active.sql;
  const activeResearchId = researchId ?? research?.active.id;
  const showing =
    !research ||
    (research.operationalView === null && research.active.id === activeResearchId && research.active.view === "sql");

  useEffect(() => {
    if (showing) editor.current?.focus();
  }, [showing]);

  const sql = activeSqlState ? activeSqlState.sql : (draft?.sql ?? DEFAULT_SQL);
  const sqlHistory = activeSqlState?.history ?? [];
  const run = activeSqlState ? activeSqlState.run : sharedRun;
  const editingView = activeSqlState?.view;
  const isPrefilled = sql.trim() !== "" && (Boolean(activeSqlState?.prefilled) || sql !== DEFAULT_SQL);

  const setSql = (next: string) => {
    if (research && activeResearchId) {
      research.setSqlText(activeResearchId, next);
    } else {
      queryDraft.set({ ...draft, sql: next });
    }
  };

  const sqlFix = useSqlFix(
    research?.scope ?? null,
    research?.researches.find((item) => item.id === activeResearchId)?.agent.harnessId ?? null,
  );
  const proposed =
    sqlFix.fix?.status === "ready" && sqlFix.fix.proposal.sql !== null && sqlFix.fix.target.editorSql === sql;

  const dismissFix = useEffectEvent(sqlFix.dismiss);
  useEffect(() => dismissFix(), [run]);

  const submit = () => {
    const selection = selectedTarget(sql, editor.current?.getSelection?.());
    setRanSelection(selection);
    if (selection) {
      const selected = selection.sql;
      setExecutedSql(selected);
      if (research && activeResearchId) {
        research.runSql(activeResearchId, selected);
      } else {
        runQuery(selected, draft?.scope);
      }
      return;
    }
    setExecutedSql(sql);
    if (research && activeResearchId) {
      research.runSql(activeResearchId);
    } else {
      runQuery(sql, draft?.scope);
    }
  };

  const openOrRunPreview = (previewSql: string) => {
    if (research) {
      setExecutedSql(previewSql);
      research.openSql(previewSql, { run: true });
      return;
    }
    pickStarter(previewSql, true);
  };

  const restoreHistory = (entry: string) => {
    if (research && activeResearchId) {
      research.restoreSqlHistory(activeResearchId, entry);
    } else {
      setSql(entry);
    }
    editor.current?.focus();
  };

  const fixTarget = activeSqlState ? failedTarget(sql, activeSqlState.run, ranSelection) : null;

  const applyFix = (fixed: string) => {
    if (!research || !activeResearchId || !sqlFix.fix) return;
    const next = applySqlFix(sql, sqlFix.fix.target, fixed);
    if (next === null) return;
    research.restoreSqlHistory(activeResearchId, next, activeSqlState?.view);
    editor.current?.focus();
  };

  const cancel = () => {
    if (research && activeResearchId) {
      research.cancelSql(activeResearchId);
    } else {
      cancelQuery();
    }
  };

  const pickStarter = (starter: string, runImmediately = false) => {
    cancel();
    setSql(starter);
    if (runImmediately) {
      setExecutedSql(starter);
      if (research && activeResearchId) {
        research.runSql(activeResearchId, starter);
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
        {editingView && research && activeResearchId ? (
          <p className="flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
            <span className="truncate">
              Editing <span className="font-mono text-foreground">views.{editingView}</span>
            </span>
            <Button
              type="button"
              size="icon-xs"
              variant="ghost"
              aria-label={`Stop editing views.${editingView}`}
              title="Stop editing this view"
              onClick={() => research.setSqlView(activeResearchId)}
            >
              <X />
            </Button>
          </p>
        ) : (
          <p className="min-w-0 truncate text-xs text-muted-foreground">Read-only SQL on saved pages</p>
        )}
        <div className="ml-auto flex shrink-0 items-center gap-2">
          {sqlHistory.length > 0 && (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button type="button" variant="ghost" size="sm" title="Previous SQL queries in this research">
                  <History />
                  Recent ({sqlHistory.length})
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="max-w-96 min-w-64">
                {sqlHistory.map((entry, index) => (
                  <DropdownMenuItem key={`${index}:${entry}`} onSelect={() => restoreHistory(entry)}>
                    <span className="truncate font-mono text-xs">{historyPreview(entry)}</span>
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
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
              variant="ghost"
              size="sm"
              disabled={sql.trim() === ""}
              onClick={() => setSaveDialogOpen(true)}
            >
              <Layers />
              {editingView ? "Save view" : "Save as view"}
            </Button>
          )}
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
          >
            {run.status === "running" ? (
              <Button variant="outline" size="sm" className="bg-panel shadow-sm" onClick={cancel}>
                <Square />
                Cancel
                <Kbd>esc</Kbd>
              </Button>
            ) : (
              <Button
                variant="outline"
                size="sm"
                className="bg-panel shadow-sm"
                onClick={submit}
                disabled={sql.trim() === ""}
              >
                <Play className="fill-current" />
                {hasSelection ? "Run selection" : "Run"}
                <Kbd>{shortcut("↩")}</Kbd>
              </Button>
            )}
          </SqlEditor>
          {research && sqlFix.fix && (
            <SqlFixPanel
              fix={sqlFix.fix}
              editorSql={sql}
              onApply={applyFix}
              onDismiss={sqlFix.dismiss}
              onOpenUrl={(url, newResearch) => research.openBrowse(url, { newResearch })}
            />
          )}
          {run.status === "running" ? (
            <QueryProgress startedAt={run.startedAt} onCancel={cancel} />
          ) : run.status === "failed" ? (
            !proposed && (
              <div role="alert" className="overflow-auto border-b bg-panel px-4 py-3 text-xs">
                <p className="font-medium text-destructive-foreground">SQL failed</p>
                <p className="my-2 font-mono wrap-anywhere whitespace-pre-wrap select-text">{run.message}</p>
                {research && sqlFix.fix && (
                  <SqlFixMessage fix={sqlFix.fix} onOpenUrl={(url, newResearch) => research.openBrowse(url, { newResearch })} />
                )}
                <div className="flex flex-wrap gap-2">
                  {sqlFix.fix?.status === "running" ? (
                    <>
                      <Button size="xs" variant="outline" aria-busy="true" className="pointer-events-none">
                        <LoadingTiles />
                        Fixing…
                      </Button>
                      <Button size="xs" variant="ghost" onClick={sqlFix.dismiss}>
                        Cancel
                      </Button>
                    </>
                  ) : (
                    fixTarget && (
                      <>
                        <Button size="xs" variant="outline" onClick={() => void sqlFix.start(fixTarget, run.message)}>
                          <TextPen />
                          Fix SQL
                        </Button>
                        <Button size="xs" variant="ghost" onClick={() => editor.current?.focus()}>
                          Edit SQL
                        </Button>
                      </>
                    )
                  )}
                </div>
              </div>
            )
          ) : run.status === "done" ? (
            (() => {
              const ranSql =
                "sql" in run && typeof run.sql === "string" && run.sql.length > 0
                  ? run.sql
                  : (executedSql ?? sql);
              return (
                <ResultsTable
                  key={run.id}
                  result={run.result}
                  sql={ranSql}
                  sqlChanged={ranSql.trim() !== sql.trim()}
                  onRerun={submit}
                />
              );
            })()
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

        <Inspector open>
          <TableBrowser
            views={views}
            viewsError={viewsQuery.error}
            onPreview={(table) => openOrRunPreview(previewQuery(table.name))}
            onPreviewView={(view) => openOrRunPreview(previewQuery(`views.${view.name}`))}
            onInspectView={
              research
                ? (view) => {
                    selectedViewName.set(view.name);
                    research.openOperational("views");
                  }
                : undefined
            }
            onInsert={(text) => editor.current?.insert(text)}
          />
        </Inspector>
      </div>

      {viewScope && saveDialogOpen && (
        <SaveViewDialog
          scope={viewScope}
          sql={sql}
          editing={editingView}
          onClose={() => setSaveDialogOpen(false)}
          onSaved={(name) => {
            if (research && activeResearchId) research.setSqlView(activeResearchId, name);
          }}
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
