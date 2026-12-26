import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ResearchContextValue } from "@/app/research";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { agentBridge } from "@/features/agent/bridge";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { runOneShot } from "@/features/agent/one-shot";
import {
  type AgentTab,
  type SelectionsPage,
  buildSelectionsContextChip,
  buildSqlContextChip,
  toPromptContexts,
} from "@/features/agent/state";
import { readSqlFixProposal } from "@/features/query/sql-fix-state";
import { useSaveView } from "@/features/views/queries";
import { type Scope, type Value, control } from "@/lib/control";
import { count } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { useTwinMarks } from "./highlight-menu";
import { formatSqlCoverage } from "./history";
import { parseDocumentContent } from "./sql";
import { type Column, SHOWN_ROWS, countSql, rowsSql } from "./twins";
import type { Pick } from "./use-highlight";

const NAME_LINE = /^--[ \t]*([a-z][a-z0-9_]{0,63})[ \t]*\n/;

export type Proposal = { sql: string; name: string; description: string };

export function readProposal(tab: AgentTab): Proposal | string {
  const { sql, explanation } = readSqlFixProposal(tab);
  if (!sql) return explanation || "The AI harness gave no answer.";
  return {
    sql: sql.replace(NAME_LINE, "").trim().replace(/;+$/, ""),
    name: NAME_LINE.exec(sql)?.[1] ?? "",
    description: explanation,
  };
}

type Ai = { status: "idle" } | { status: "running"; queries: number } | { status: "none"; reason: string };

function cellText(value: Value): string {
  if (value === null) return "";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

function shortAddress(url: string): string {
  return url.replace(/^https?:\/\/(www\.)?[^/]+\//, "/");
}

export function TableTray({
  scope,
  page,
  pick,
  research,
  onClose,
}: {
  scope: Scope;
  page: SelectionsPage;
  pick: Pick;
  research: ResearchContextValue;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const columns = pick.twins?.columns ?? [];
  const [table, setTable] = useState<Proposal & { order: Column[] }>(() => ({
    order: columns,
    sql: pick.twins?.sql(page.site) ?? "",
    name: "",
    description: `One row for each item like the one highlighted on ${page.url}, from the saved pages of ${page.site}.`,
  }));
  const [ai, setAi] = useState<Ai>({ status: "idle" });
  const [name, setName] = useState("");
  const stop = useRef<(() => void) | null>(null);
  const save = useSaveView(scope);
  useEffect(() => () => stop.current?.(), []);
  useTwinMarks("data-table-twin", pick, save.isSuccess);
  useEffect(() => pick.twins?.source?.scrollIntoView({ block: "center" }), [pick.twins]);

  const run = (sql: string) => ({
    queryKey: ["browse", "table", scope.generation, scope.networkId, sql],
    queryFn: ({ signal }: { signal: AbortSignal }) => control.sql(sql, signal, scope),
    networkMode: "always" as const,
    staleTime: 60_000,
    retry: false,
  });
  const rows = useQuery(run(rowsSql(table.sql, page.url, table.order)));
  const totals = useQuery(run(countSql(table.sql, page.url)));
  const source = useQuery(documentContentQueryOptions(scope, page.site, page.captureId, 0));
  const parseError = source.data ? parseDocumentContent(source.data.rows)?.parseError ?? null : null;
  const [total, pages, here] = (totals.data?.rows[0] ?? []).map(Number);
  const loading = rows.isPending || totals.isPending || source.isPending;
  const failed = rows.error ?? totals.error ?? source.error;
  const missing = !loading && !failed && (parseError !== null || here === 0);
  const urlColumn = rows.data?.columns.indexOf("url") ?? -1;
  const pickedFirst = (row: Value[]) => urlColumn >= 0 && row[urlColumn] === page.url && row.includes(columns[0]?.value ?? null);
  const shownRows = [...(rows.data?.rows ?? [])].sort((a, b) => Number(pickedFirst(b)) - Number(pickedFirst(a)));
  const coverage = formatSqlCoverage([rows.data, totals.data]);

  function improve() {
    setAi({ status: "running", queries: 0 });
    const contexts = [
      buildSelectionsContextChip({ ...page, selections: pick.selections }),
      buildSqlContextChip({ sql: table.sql, error: failed?.message }),
    ];
    stop.current = runOneShot({
      queryClient,
      scope,
      preferredHarnessId: research.active.agent.harnessId,
      name: "view-proposal",
      startSession: agentBridge.startViewProposal,
      send: (sessionId) =>
        agentBridge.prompt(
          sessionId,
          "Make a table of everything like what I highlighted. The attached SQL was worked out automatically and may be wrong or incomplete.",
          toPromptContexts(contexts),
        ),
      onProgress: (tab) =>
        setAi({ status: "running", queries: tab.items.filter((item) => item.kind === "sql").length }),
      onDone: (tab) => {
        const proposal = readProposal(tab);
        if (typeof proposal === "string") return setAi({ status: "none", reason: proposal });
        setTable({ ...proposal, order: [] });
        setName((current) => (current.trim() ? current : proposal.name));
        setAi({ status: "idle" });
      },
      onFailed: (reason) => setAi({ status: "none", reason }),
    });
  }

  function keep() {
    save.mutate({
      name: name.trim(),
      sql: table.sql,
      description: table.description,
      column_descriptions: {},
      dry_run: false,
      create_only: true,
    });
  }

  return (
    <section
      aria-label="Table"
      className="flex h-[46%] min-h-48 shrink-0 animate-[owc-row-in_180ms_ease-out_both] flex-col border-t bg-background text-xs motion-reduce:animate-none"
    >
      <header className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b px-4 py-2">
        <p role="status" className="flex min-w-0 items-center gap-2">
          {loading ? (
            <>
              <LoadingTiles />
              <span className="text-muted-foreground">Looking through the saved pages of {page.site}…</span>
            </>
          ) : failed || missing ? (
            <span className="font-medium">No table yet</span>
          ) : (
            <>
              <span className="text-[13px] font-semibold tabular-nums">{count(total, "row")}</span>
              <span className="truncate text-muted-foreground">
                from {count(pages, "saved page")} of {page.site}
                {total > SHOWN_ROWS && ` · first ${SHOWN_ROWS} shown`}
              </span>
            </>
          )}
        </p>
        <div className="ml-auto flex items-center gap-2">
          {ai.status === "running" ? (
            <span role="status" className="flex items-center gap-2 text-muted-foreground">
              <LoadingTiles />
              {ai.queries > 0 ? `Checking other pages · ${count(ai.queries, "query", "queries")}` : "Starting your AI…"}
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => {
                  stop.current?.();
                  setAi({ status: "idle" });
                }}
              >
                Stop
              </Button>
            </span>
          ) : (
            !save.isSuccess && !save.isPending && !loading && !parseError && (
              <Button type="button" size="xs" variant="ghost" className="text-muted-foreground" onClick={improve}>
                <AgentIcon />
                {failed || missing ? "Find with AI" : "Improve with AI"}
              </Button>
            )
          )}
          {save.isSuccess ? (
            <>
              <span className="flex items-center gap-1.5 font-medium">
                <span aria-hidden="true" className="size-2 rounded-[2px] bg-success" />
                Kept as {save.data.name}
              </span>
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={() => research.openSql(`SELECT * FROM views.${save.data.name} LIMIT 100`, { run: true })}
              >
                Open in SQL
                <ArrowUpRight />
              </Button>
            </>
          ) : (
            <form
              className="flex items-center"
              onSubmit={(event) => {
                event.preventDefault();
                keep();
              }}
            >
              <input
                aria-label="Table name"
                placeholder="name_this_table"
                spellCheck={false}
                value={name}
                disabled={save.isPending}
                onChange={(event) => setName(event.target.value.toLowerCase().replace(/[^a-z0-9_]+/g, "_"))}
                className="h-7 w-40 rounded-l-md border border-r-0 bg-card px-2.5 font-mono text-[11.5px] outline-none placeholder:text-muted-foreground/70 focus-visible:border-input"
              />
              <Button
                type="submit"
                size="sm"
                className="h-7 rounded-l-none"
                disabled={loading || Boolean(failed) || missing || ai.status === "running" || save.isPending || !name.trim()}
              >
                {save.isPending ? "Keeping…" : "Keep table"}
              </Button>
            </form>
          )}
          <Button type="button" size="icon-xs" variant="ghost" aria-label="Close table" title="Close" onClick={onClose}>
            <X />
          </Button>
        </div>
      </header>

      {(save.error || ai.status === "none" || coverage?.uncertain) && (
        <div role="alert" className="shrink-0 space-y-1 border-b bg-warning/10 px-4 py-2 text-warning-foreground select-text">
          {save.error && <p className="wrap-anywhere">{save.error.message}</p>}
          {ai.status === "none" && <AssistantMarkdown compact text={ai.reason} onOpenUrl={(url) => research.openBrowse(url)} />}
          {coverage?.uncertain && <p>{coverage.text}</p>}
        </div>
      )}

      {failed || missing ? (
        <p className="p-4 text-muted-foreground wrap-anywhere select-text">
          {parseError
            ? `This page could not be parsed (${parseError}), so there is nothing to make a table from.`
            : failed
              ? `Could not work this out: ${failed.message}`
              : "The saved copy of this page has no rows that match your highlight, so the pattern is probably wrong."}
        </p>
      ) : (
        <div className="min-h-0 flex-1 overflow-auto">
          <table aria-label="Everything like the highlight" className="w-full border-separate border-spacing-0 text-left">
            <thead className="sticky top-0 z-10 bg-table-header">
              <tr>
                <th aria-hidden="true" className="w-9 min-w-9 border-b" />
                {(rows.data?.columns ?? columns.map((column) => column.name)).map((column) => (
                  <th key={column} className="h-7 border-b pr-6 font-mono text-[10.5px] font-medium whitespace-nowrap text-muted-foreground">
                    {column === "url" ? "saved page" : column}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {shownRows.map((row, index) => {
                const address = urlColumn >= 0 ? cellText(row[urlColumn]) : "";
                const onPage = address === page.url;
                return (
                  <tr key={index} className={index === 0 && pickedFirst(row) ? "bg-info/10" : "hover:bg-foreground/4"}>
                    <td className="w-9 min-w-9 border-b border-border/60 pl-4">
                      <span
                        aria-hidden="true"
                        className={`block size-[7px] rounded-[1.5px] ${save.isSuccess ? "bg-success" : onPage ? "bg-info" : "bg-foreground/15"}`}
                      />
                    </td>
                    {row.map((value, column) => (
                      <td
                        key={column}
                        title={cellText(value)}
                        className={`h-7 max-w-80 truncate border-b border-border/60 pr-6 select-text ${column === urlColumn ? "font-mono text-[11px] text-muted-foreground" : ""}`}
                      >
                        {column === urlColumn ? shortAddress(address) : cellText(value)}
                      </td>
                    ))}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
