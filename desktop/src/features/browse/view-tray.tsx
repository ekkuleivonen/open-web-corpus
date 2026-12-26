import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Check, Save, Sparkles, X } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import type { ResearchContextValue } from "@/app/research";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingProgress, LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { agentBridge } from "@/features/agent/bridge";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { runOneShot } from "@/features/agent/one-shot";
import {
  type AgentTab,
  type SelectionsPage,
  buildSelectionsContextChip,
  buildSqlContextChip,
  buildViewContextChip,
  toPromptContexts,
} from "@/features/agent/state";
import { readSqlFixProposal } from "@/features/query/sql-fix-state";
import { useSaveView } from "@/features/views/queries";
import { type Scope, type Value, control } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { formatSqlCoverage } from "./history";
import { parseDocumentContent } from "./sql";
import { similarCaptures } from "./surroundings";
import { type Column, countSql, rowsSql } from "./twins";
import { type Pick, useKeptHighlight } from "./use-highlight";

const MESSAGE_MS = 4_500;
const AI_MESSAGES = [
  "Reading what you highlighted…",
  "Finding pages that look the same…",
  "Finding pages that almost do…",
  "Checking for gaps and odd ones out…",
  "Comparing values with the saved pages…",
  "Naming the columns…",
  "Running it once more to be sure…",
];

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

type Ai = { status: "waiting" } | { status: "cancelled" } | { status: "done" } | { status: "running" } | { status: "none"; reason: string };

function AiProgress({ startedAt, onCancel }: { startedAt: number; onCancel: () => void }) {
  const [message, setMessage] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setMessage((current) => (current + 1) % AI_MESSAGES.length), MESSAGE_MS);
    return () => window.clearInterval(timer);
  }, []);
  return <LoadingProgress startedAt={startedAt} label={AI_MESSAGES[message]} onCancel={onCancel} />;
}

function cellText(value: Value): string {
  if (value === null) return "";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

function shortAddress(url: string): string {
  return url.replace(/^https?:\/\/(www\.)?[^/]+\//, "/");
}

export function ViewTray({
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
  const [ai, setAi] = useState<Ai>({ status: "waiting" });
  const [name, setName] = useState("");
  const [startedAt, setStartedAt] = useState(() => Date.now());
  const stop = useRef<(() => void) | null>(null);
  const save = useSaveView(scope);
  useKeptHighlight(pick.leaves);

  const run = (sql: string) => ({
    queryKey: ["browse", "table", scope.generation, scope.networkId, sql],
    queryFn: ({ signal }: { signal: AbortSignal }) => control.sql(sql, signal, scope),
    networkMode: "always" as const,
    staleTime: 60_000,
    retry: false,
    enabled: table.sql !== "",
  });
  const onPage = useQuery(run(rowsSql(table.sql, page.url, table.order, true)));
  const elsewhere = useQuery(run(rowsSql(table.sql, page.url, table.order, false)));
  const totals = useQuery(run(countSql(table.sql, page.url)));
  const source = useQuery(documentContentQueryOptions(scope, page.site, page.captureId, 0));
  const parseError = source.data ? parseDocumentContent(source.data.rows)?.parseError ?? null : null;
  const [total, pages, here] = (totals.data?.rows[0] ?? []).map(Number);
  const unmatched = table.sql === "";
  const loading = !unmatched && (onPage.isPending || elsewhere.isPending || totals.isPending) || source.isPending;
  const failed = onPage.error ?? elsewhere.error ?? totals.error ?? source.error;
  const missing = !loading && !failed && (unmatched || parseError !== null || here === 0);
  const names = onPage.data?.columns ?? [];
  const urlColumn = names.indexOf("url");
  const first = columns[0]?.value ?? null;
  
  const rowsHere = [...(onPage.data?.rows ?? [])].sort((a, b) => Number(b.includes(first)) - Number(a.includes(first)));
  const rows = [...rowsHere, ...(elsewhere.data?.rows ?? [])];
  const pickedFirst = rowsHere[0]?.includes(first) ?? false;
  const working = ai.status === "waiting" || ai.status === "running";
  const busy = loading || working;
  const others = total - here;
  const otherPages = pages - Number(here > 0);
  const coverage = formatSqlCoverage([onPage.data, elsewhere.data, totals.data]);

  function improve() {
    setStartedAt(Date.now());
    setAi({ status: "running" });
    const looking = new AbortController();
    const kind = pick.selections[0]?.kind;
    const similar = similarCaptures(scope, page, kind === "text" ? "dom" : kind === "json" ? "json" : null, looking.signal);
    const excerpt = pick.excerpt();
    const cancel = runOneShot({
      queryClient,
      scope,
      preferredHarnessId: research.active.agent.harnessId,
      name: "view-proposal",
      startSession: agentBridge.startViewProposal,
      send: async (sessionId) =>
        agentBridge.prompt(
          sessionId,
          "Make a view of everything like what I highlighted.",
          toPromptContexts([
            buildSelectionsContextChip({ ...page, selections: pick.selections, excerpt, similar: await similar }),
          ]),
        ),
      onDone: (tab) => {
        const proposal = readProposal(tab);
        if (typeof proposal === "string") return setAi({ status: "none", reason: proposal });
        setTable({ ...proposal, order: [] });
        setName((current) => (current.trim() ? current : proposal.name));
        setAi({ status: "done" });
      },
      onFailed: (reason) => setAi({ status: "none", reason }),
    });
    stop.current = () => {
      looking.abort();
      cancel();
    };
  }

  const start = useEffectEvent(() => {
    if (parseError) setAi({ status: "cancelled" });
    else improve();
  });
  useEffect(() => {
    if (source.isPending) return;
    start();
    return () => stop.current?.();
  }, [source.isPending]);

  function continueInChat() {
    const highlight = buildSelectionsContextChip({ ...page, selections: pick.selections });
    const view = save.data
      ? buildViewContextChip(save.data)
      : { ...buildSqlContextChip({ sql: table.sql, error: failed?.message }), label: name.trim() || "New view" };
    research.openAgent({
      contexts: table.sql ? [highlight, view] : [highlight],
      draft: table.sql ? "Change this view: " : "Make a view of everything like this: ",
    });
  }

  function saveView() {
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
      aria-label="New view"
      className="flex h-[46%] min-h-48 shrink-0 animate-[owc-row-in_180ms_ease-out_both] flex-col border-t bg-background text-xs motion-reduce:animate-none"
    >
      <header className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-b px-4 py-2">
        <p role="status" className="flex min-w-0 items-center gap-2 whitespace-nowrap">
          {busy ? (
            <span className="font-medium">New view</span>
          ) : failed || missing ? (
            <span className="font-medium">No view yet</span>
          ) : (
            <>
              <span className="text-[13px] font-semibold tabular-nums">{count(total, "row")}</span>
              <span className="truncate text-muted-foreground">
                {formatNumber(here)} on this page ·{" "}
                {others > 0 ? `${formatNumber(others)} on ${count(otherPages, "other page")}` : "none on other saved pages yet"}
              </span>
            </>
          )}
        </p>
        <div className="ml-auto flex shrink-0 items-center gap-2">
          {!save.isSuccess && !save.isPending && !busy && !parseError && ai.status !== "done" && (
            <Button type="button" size="xs" variant="ghost" className="text-muted-foreground" onClick={improve}>
              <Sparkles />
              {failed || missing ? "Find with AI" : "Improve with AI"}
            </Button>
          )}
          {!busy && !save.isPending && !parseError && (
            <Button type="button" size="xs" variant="ghost" className="text-muted-foreground" onClick={continueInChat}>
              <AgentIcon />
              Continue in chat
            </Button>
          )}
          {save.isSuccess ? (
            <>
              <span className="flex items-center gap-1.5 font-medium">
                <Check className="size-3.5 text-success-foreground" aria-hidden="true" />
                Saved as views.{save.data.name}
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
                saveView();
              }}
            >
              <input
                aria-label="View name"
                placeholder="view_name"
                spellCheck={false}
                value={name}
                disabled={save.isPending}
                onChange={(event) => setName(event.target.value.toLowerCase().replace(/[^a-z0-9_]+/g, "_"))}
                className="h-7 w-40 rounded-l-md border border-r-0 bg-card px-2.5 font-mono text-[11.5px] outline-none placeholder:text-muted-foreground/70 focus-visible:border-input"
              />
              <Button
                type="submit"
                size="sm"
                aria-label="Save view"
                title="Save view"
                className="h-7 rounded-l-none"
                disabled={busy || Boolean(failed) || missing || save.isPending || !name.trim()}
              >
                {save.isPending ? <LoadingTiles /> : <Save />}
                Save
              </Button>
            </form>
          )}
          <Button type="button" size="icon-xs" variant="ghost" aria-label="Close view" title="Close" onClick={onClose}>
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

      {busy ? (
        working ? (
          <AiProgress
            startedAt={startedAt}
            onCancel={() => {
              stop.current?.();
              setAi({ status: "cancelled" });
            }}
          />
        ) : (
          <LoadingProgress
            startedAt={startedAt}
            label={`Looking through every saved page of ${page.site}…`}
            onCancel={onClose}
          />
        )
      ) : failed || missing ? (
        <p className="p-4 text-muted-foreground wrap-anywhere select-text">
          {parseError
            ? `This page could not be parsed (${parseError}), so there is nothing to make a view from.`
            : failed
              ? `Could not work this out: ${failed.message}`
              : unmatched
                ? "OWC found nothing built like your highlight by itself. Your AI may still find it."
                : "The saved copy of this page has no rows that match your highlight, so the pattern is probably wrong."}
        </p>
      ) : (
        <div className="min-h-0 flex-1 overflow-auto">
          <table aria-label="Everything like the highlight" className="w-full border-separate border-spacing-0 text-left">
            <thead className="sticky top-0 z-10 bg-table-header">
              <tr>
                {names.map((name) => (
                  <th
                    key={name}
                    className="h-7 border-b px-4 font-mono text-[10.5px] font-medium whitespace-nowrap text-muted-foreground"
                  >
                    {name === "url" ? "saved page" : name}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row, index) => (
                <tr key={index} className={pickedFirst && index === 0 ? "bg-info/10" : "hover:bg-foreground/4"}>
                  {row.map((value, column) => (
                    <td
                      key={column}
                      title={cellText(value)}
                      className={`h-7 max-w-80 truncate border-b border-border/60 px-4 select-text ${column === urlColumn ? "font-mono text-[11px] text-muted-foreground" : ""}`}
                    >
                      {column === urlColumn ? shortAddress(cellText(value)) : cellText(value)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
