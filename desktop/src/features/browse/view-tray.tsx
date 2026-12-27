import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Check, RefreshCw, Save, SquareTerminal, X } from "lucide-react";
import { type ReactNode, useEffect, useEffectEvent, useMemo, useRef, useState } from "react";
import type { ResearchContextValue } from "@/app/research";
import { type Column, DataTable } from "@/components/data-table";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingProgress, LoadingTiles } from "@/components/loading-progress";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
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
import { useSaveView, useViews } from "@/features/views/queries";
import { type Scope, type Value, control } from "@/lib/control";
import { count, errorText, formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { formatSqlCoverage } from "./history";
import { SHOWN_ROWS, countSql, parseDocumentContent, rowsSql } from "./sql";
import { similarCaptures } from "./surroundings";
import { type Pick, useKeptHighlight } from "./use-highlight";

const MESSAGE_MS = 4_500;
const MESSAGES = {
  reading: ["Reading what you highlighted…", "Working out what one row is…", "Choosing the columns…"],
  checking: [
    "Looking through your saved pages…",
    "Comparing pages that look the same…",
    "Looking for pages that almost do…",
    "Checking for gaps and odd ones out…",
  ],
  opening: ["Getting the rows…"],
};

const NAME_LINE = /^--[ \t]*([a-z][a-z0-9_]{0,63})[ \t]*\n/;
const NOTE_LINE = /^--[ \t]*([A-Za-z_][A-Za-z0-9_]*)[ \t]*:[ \t]*(\S.*)\n/;
const SAVED_VIEW = /^SELECT \* FROM views\.([a-z0-9_]+)$/i;
const MIN_PARTIAL_MATCH = 3;
const MAX_NAME_LENGTH = 64;
const MAX_NOTE_BYTES = 256;
const SAVING_DELAY_MS = 150;
const SAVED_MS = 1_200;
const BUTTON_BORDERS = 2;

type Proposal = { sql: string; name: string; description: string; notes: Record<string, string> };
type Stage = keyof typeof MESSAGES;
type Ai =
  | { status: "running"; stage: Stage }
  | { status: "stopped" }
  | { status: "done"; checked: boolean }
  | { status: "declined"; reason: string }
  | { status: "failed"; reason: string };
type Row = { index: number; values: Value[] };

function readProposal(tab: AgentTab): Proposal | string {
  const { sql, explanation } = readSqlFixProposal(tab);
  if (!sql) return explanation || "The AI harness gave no answer.";
  let rest = sql.replace(NAME_LINE, "");
  const notes: Record<string, string> = {};
  for (let line = NOTE_LINE.exec(rest); line; line = NOTE_LINE.exec(rest)) {
    notes[line[1]] = clean(line[2]);
    rest = rest.slice(line[0].length);
  }
  return {
    sql: rest.trim().replace(/;+$/, ""),
    name: NAME_LINE.exec(sql)?.[1] ?? "",
    description: explanation,
    notes,
  };
}

function savableNotes(notes: Record<string, string>, columns: readonly string[]): Record<string, string> {
  const fits = (note: string) => new TextEncoder().encode(note).length <= MAX_NOTE_BYTES;
  return Object.fromEntries(Object.entries(notes).filter(([column, note]) => columns.includes(column) && fits(note)));
}

function hasChecked(tab: AgentTab): boolean {
  return tab.items.some((item) => item.kind === "sql" && item.status === "done");
}

function AiProgress({ stage, startedAt, onCancel }: { stage: Stage; startedAt: number; onCancel: () => void }) {
  const [step, setStep] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setStep((current) => current + 1), MESSAGE_MS);
    return () => window.clearInterval(timer);
  }, []);
  const messages = MESSAGES[stage];
  return <LoadingProgress startedAt={startedAt} label={messages[step % messages.length]} onCancel={onCancel} />;
}

function cellText(value: Value): string {
  if (value === null) return "";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

function clean(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function likeness(cell: string, shown: string): number {
  if (cell === shown) return 2;
  return Number(Math.min(cell.length, shown.length) >= MIN_PARTIAL_MATCH && (cell.includes(shown) || shown.includes(cell)));
}

function shownValues({ selections, leaves }: Pick): string[] {
  const values = selections.flatMap((selection) => {
    if (selection.kind === "json") return [selection.raw.startsWith('"') ? unquoted(selection.raw) : selection.raw];
    return selection.kind === "csv" ? [selection.value] : leaves.map((leaf) => leaf.textContent ?? "");
  });
  return values.map((value) => clean(clean(value).replace(/…$|\.\.\.$/, ""))).filter(Boolean);
}

function unquoted(raw: string): string {
  try {
    return String(JSON.parse(raw));
  } catch {
    return raw.slice(1);
  }
}

function highlightedRow(rows: readonly Value[][], pick: Pick): number {
  const shown = shownValues(pick);
  const scores = rows.map((row) => {
    const cells = row.map((value) => clean(cellText(value)));
    return shown.reduce((sum, text) => sum + Math.max(0, ...cells.map((cell) => likeness(cell, text))), 0);
  });
  const best = Math.max(0, ...scores);
  return best > 0 && scores.indexOf(best) === scores.lastIndexOf(best) ? scores.indexOf(best) : -1;
}

function unusedName(wanted: string, taken: ReadonlySet<string>): string {
  let free = wanted;
  for (let next = 2; wanted && taken.has(free); next += 1) {
    const suffix = `_${next}`;
    free = `${wanted.slice(0, MAX_NAME_LENGTH - suffix.length)}${suffix}`;
  }
  return free;
}

function Cell({ value, origin }: { value: Value; origin: string }) {
  if (value === null) return <span className="text-muted-foreground">null</span>;
  const text = cellText(value);
  const short = text.startsWith(`${origin}/`) ? text.slice(origin.length) : text;
  return (
    <span
      className="block truncate select-text"
      onMouseEnter={({ currentTarget }) => {
        currentTarget.title = short !== text || currentTarget.scrollWidth > currentTarget.clientWidth ? text : "";
      }}
    >
      {short}
    </span>
  );
}

function SaveButton({
  saving,
  saved,
  disabled,
  onOpen,
}: {
  saving: boolean;
  saved: string | undefined;
  disabled: boolean;
  onOpen: () => void;
}) {
  const [step, setStep] = useState<"save" | "saving" | "saved" | "open">("save");
  const [width, setWidth] = useState<number>();
  const label = useRef<HTMLSpanElement | null>(null);

  useEffect(() => {
    if (saved) {
      setStep("saved");
      const timer = window.setTimeout(() => setStep("open"), SAVED_MS);
      return () => window.clearTimeout(timer);
    }
    if (saving) {
      const timer = window.setTimeout(() => setStep("saving"), SAVING_DELAY_MS);
      return () => window.clearTimeout(timer);
    }
    setStep("save");
  }, [saving, saved]);

  useEffect(() => {
    if (!label.current || typeof ResizeObserver === "undefined") return;
    const { current } = label;
    const observer = new ResizeObserver(() => {
      if (current.offsetWidth > 0) setWidth(current.offsetWidth + BUTTON_BORDERS);
    });
    observer.observe(current);
    return () => observer.disconnect();
  }, []);

  const opens = step === "open";
  return (
    <>
      <Button
        type={saved ? "button" : "submit"}
        size="sm"
        variant={opens ? "outline" : "default"}
        aria-label={step === "save" ? "Save view" : undefined}
        aria-busy={saving}
        disabled={disabled}
        style={{ width }}
        className="overflow-hidden rounded-l-none px-0 transition-[width,background-color,border-color,color] duration-200 ease-out motion-reduce:transition-none"
        onClick={opens ? onOpen : undefined}
      >
        <span ref={label} className="flex shrink-0 items-center px-2.5">
          <span
            key={step}
            className="flex items-center gap-1.5 animate-[owc-row-in_180ms_ease-out_both] motion-reduce:animate-none"
          >
            {step === "save" && <><Save /> Save</>}
            {step === "saving" && <><LoadingTiles className="[&>span]:bg-current" /> Saving</>}
            {step === "saved" && <><Check /> {saved}</>}
            {step === "open" && <><SquareTerminal /> Open in SQL</>}
          </span>
        </span>
      </Button>
      <span role="status" className="sr-only">{saved}</span>
    </>
  );
}

function Warning({ children }: { children: ReactNode }) {
  return (
    <div
      role="alert"
      className="flex shrink-0 items-start gap-2 border-b bg-warning/10 px-4 py-1.5 text-warning-foreground select-text"
    >
      <AlertTriangle className="mt-px size-3.5 shrink-0" aria-hidden="true" />
      <p className="max-h-24 min-w-0 overflow-auto wrap-anywhere">{children}</p>
    </div>
  );
}

export function ViewTray({
  scope,
  page,
  refreshTick,
  pick,
  hidden,
  research,
  onClose,
}: {
  scope: Scope;
  page: SelectionsPage;
  refreshTick: number;
  pick: Pick;
  hidden: boolean;
  research: ResearchContextValue;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const [proposal, setProposal] = useState<Proposal | null>(null);
  const [ai, setAi] = useState<Ai>({ status: "running", stage: "reading" });
  const [name, setName] = useState("");
  const [openedAt] = useState(() => Date.now());
  const [startedAt, setStartedAt] = useState(openedAt);
  const stop = useRef<(() => void) | null>(null);
  const save = useSaveView(scope);
  const views = useViews(scope).data;
  const [bounds] = useState(() => ({ initial: Math.round(window.innerHeight * 0.38), min: 192, max: window.screen.height || 1_200 }));
  const { size: height, resize, commit, reset } = useResizableSize("browse-view-tray", bounds);
  useKeptHighlight(pick);

  const working = ai.status === "running";

  const previewKey = ["browse", "table", scope.generation, scope.networkId, page.captureId, refreshTick, openedAt];
  const attemptKey = [...previewKey, startedAt];
  const preview = (sql: string) =>
    [rowsSql(sql, page.url, true), rowsSql(sql, page.url, false), countSql(sql, page.url)].map((query) => ({
      queryKey: [...attemptKey, query],
      queryFn: ({ signal }: { signal: AbortSignal }) => control.sql(query, signal, scope),
      networkMode: "always" as const,
      staleTime: Infinity,
      retry: false,
    }));
  const [here$, others$, totals$] = preview(proposal?.sql ?? "");
  const enabled = proposal !== null;
  const onPage = useQuery({ ...here$, enabled });
  const elsewhere = useQuery({ ...others$, enabled });
  const totals = useQuery({ ...totals$, enabled });
  const source = useQuery(documentContentQueryOptions(scope, page.site, page.captureId, refreshTick));
  const parseError = source.data ? parseDocumentContent(source.data.rows)?.parseError ?? null : null;
  const [total, pages, here] = (totals.data?.rows[0] ?? []).map(Number);
  const loading = source.isPending || (enabled && (onPage.isPending || elsewhere.isPending || totals.isPending));
  const failed = onPage.error ?? elsewhere.error ?? totals.error ?? source.error;
  const missing = !loading && !failed && (!enabled || parseError !== null || here === 0);
  const busy = loading || working;
  const others = total - here;
  const otherPages = pages - Number(here > 0);
  const coverage = formatSqlCoverage([onPage.data, elsewhere.data, totals.data]);
  const existing = views?.find((view) => view.name === SAVED_VIEW.exec(proposal?.sql ?? "")?.[1]);
  const saved = save.data ?? existing;

  const { rows, picked } = useMemo(() => {
    const rowsHere = onPage.data?.rows ?? [];
    const first = highlightedRow(rowsHere, pick);
    const ordered = first < 0 ? rowsHere : [rowsHere[first], ...rowsHere.filter((_, index) => index !== first)];
    return {
      rows: [...ordered.slice(0, SHOWN_ROWS), ...(elsewhere.data?.rows ?? [])].map((values, index): Row => ({ index, values })),
      picked: first >= 0,
    };
  }, [onPage.data, elsewhere.data, pick]);
  const origin = new URL(page.url).origin;
  const notes = savableNotes(proposal?.notes ?? {}, onPage.data?.columns ?? []);
  const columns = (onPage.data?.columns ?? []).map(
    (column, index): Column<Row> => ({
      key: `${index}:${column}`,
      header: column === "url" ? "saved page" : column,
      title: notes[column],
      align: rows.some(({ values }) => typeof values[index] === "number") ? "right" : undefined,
      className: column === "url" ? "max-w-80 font-mono text-muted-foreground" : "max-w-80",
      cell: ({ values }) => <Cell value={values[index]} origin={origin} />,
    }),
  );

  const accept = useEffectEvent(async (tab: AgentTab, signal: AbortSignal) => {
    if (signal.aborted) return;
    const answer = readProposal(tab);
    if (typeof answer === "string") return setAi({ status: "declined", reason: answer });
    setAi({ status: "running", stage: "opening" });
    const latestViews = control.listViews(scope).catch(() => views ?? []);
    try {
      const [, , { rows: totalRows }] = await Promise.all(preview(answer.sql).map((query) => queryClient.fetchQuery(query)));
      if (signal.aborted) return;
      if (!(Number(totalRows[0]?.[2]) > 0)) {
        return setAi({ status: "failed", reason: "The view your AI made has no rows for this page." });
      }
    } catch (error) {
      if (!signal.aborted) setAi({ status: "failed", reason: `The SQL your AI wrote did not run. ${errorText(error)}` });
      return;
    }
    const taken = new Set((await latestViews).map((view) => view.name));
    if (signal.aborted) return;
    setProposal(answer);
    setName((current) => (current.trim() ? current : unusedName(answer.name, taken)));
    setAi({ status: "done", checked: hasChecked(tab) });
  });

  function askAi() {
    stop.current?.();
    save.reset();
    setProposal(null);
    setStartedAt(Date.now());
    setAi({ status: "running", stage: "reading" });
    const asking = new AbortController();
    const kind = pick.selections[0]?.kind;
    const similar = similarCaptures(scope, page, kind === "text" ? "dom" : kind === "json" ? "json" : null, asking.signal);
    const cancel = runOneShot({
      queryClient,
      scope,
      preferredHarnessId: research.active.agent.harnessId,
      name: "view-proposal",
      startSession: agentBridge.startViewProposal,
      send: async (sessionId) => {
        const contexts = toPromptContexts([
          buildSelectionsContextChip({ ...page, selections: pick.selections, excerpt: pick.excerpt(), similar: await similar }),
        ]);
        if (asking.signal.aborted) return;
        await agentBridge.prompt(sessionId, "Make a view of everything like what I highlighted.", contexts);
      },
      onProgress: (tab) => setAi({ status: "running", stage: tab.items.some((item) => item.kind === "sql") ? "checking" : "reading" }),
      onDone: (tab) => void accept(tab, asking.signal),
      onFailed: (reason) => setAi({ status: "failed", reason }),
    });
    stop.current = () => {
      asking.abort();
      cancel();
      void queryClient.cancelQueries({ queryKey: previewKey });
    };
  }

  function close() {
    stop.current?.();
    onClose();
  }

  function retry() {
    if (source.error) {
      stop.current?.();
      let cancelled = false;
      setStartedAt(Date.now());
      setAi({ status: "running", stage: "reading" });
      stop.current = () => {
        cancelled = true;
      };
      void source
        .refetch()
        .then((result) => {
          if (cancelled) return;
          if (result.error || (result.data && parseDocumentContent(result.data.rows)?.parseError)) {
            setAi({ status: "stopped" });
            return;
          }
          askAi();
        })
        .catch(() => {
          if (!cancelled) setAi({ status: "stopped" });
        });
      return;
    }
    askAi();
  }

  const start = useEffectEvent(() => {
    if (parseError || source.error) setAi({ status: "stopped" });
    else askAi();
  });
  useEffect(() => {
    if (source.isPending) return;
    start();
  }, [source.isPending]);
  useEffect(() => () => stop.current?.(), []);

  function continueInChat() {
    const highlight = buildSelectionsContextChip({ ...page, selections: pick.selections });
    const view = saved
      ? buildViewContextChip(saved)
      : proposal && {
          ...buildSqlContextChip({ sql: proposal.sql, error: failed ? errorText(failed) : null }),
          label: name.trim() || "New view",
        };
    research.openAgent({
      contexts: view ? [highlight, view] : [highlight],
      draft: view ? "Change this view: " : "Make a view of everything like this: ",
    });
  }

  function saveView() {
    if (!proposal || saved || save.isPending) return;
    save.mutate({
      name: name.trim(),
      sql: proposal.sql,
      description: proposal.description,
      column_descriptions: notes,
      dry_run: false,
      create_only: true,
    });
  }

  const idle = !busy && !parseError;
  const shownSaved = busy ? undefined : saved;
  return (
    <section
      aria-label="New view"
      hidden={hidden}
      style={{ height }}
      className="relative flex max-h-[calc(100%-12.5rem)] min-h-48 shrink-0 animate-[owc-row-in_180ms_ease-out_both] flex-col border-t bg-background text-xs motion-reduce:animate-none"
    >
      <ResizeHandle edge="top" size={height} onResize={resize} onCommit={commit} onReset={reset} label="Resize view" />
      <header className="flex shrink-0 items-start gap-2 border-b px-4 py-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1.5">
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
          <div className="ml-auto flex min-h-7 min-w-0 flex-wrap items-center justify-end gap-2">
            {idle && !save.isPending && !saved && (failed || missing) && (
              <Button type="button" size="xs" variant="ghost" className="text-muted-foreground hover:text-foreground" onClick={retry}>
                <RefreshCw />
                Try again
              </Button>
            )}
            {idle && (
              <Button type="button" size="xs" variant="ghost" className="text-muted-foreground hover:text-foreground" onClick={continueInChat}>
                <AgentIcon />
                Continue in chat
              </Button>
            )}
            <form
              className="flex items-center"
              onSubmit={(event) => {
                event.preventDefault();
                saveView();
              }}
            >
              <Input
                aria-label="View name"
                placeholder="view_name"
                spellCheck={false}
                value={shownSaved?.name ?? name}
                title={shownSaved && `views.${shownSaved.name}`}
                readOnly={Boolean(shownSaved) || save.isPending}
                onChange={(event) => setName(event.target.value.toLowerCase().replace(/[^a-z0-9_]+/g, "_"))}
                className="h-7 w-40 rounded-r-none border-r-0 px-2.5 font-mono text-xs"
              />
              <SaveButton
                saving={save.isPending}
                saved={shownSaved && (save.data ? "Saved" : "Already saved")}
                disabled={busy || Boolean(failed) || missing || !(shownSaved || name.trim())}
                onOpen={() => shownSaved && research.openSql(`SELECT * FROM views.${shownSaved.name} LIMIT 100`, { run: true })}
              />
            </form>
          </div>
        </div>
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          aria-label="Close view"
          title="Close"
          className="my-0.5 disabled:opacity-100"
          disabled={save.isPending}
          onClick={close}
        >
          <X />
        </Button>
      </header>

      {save.error && <Warning>{errorText(save.error)}</Warning>}
      {!busy && !failed && !missing && ai.status === "done" && !ai.checked && (
        <Warning>Your AI did not check other saved pages, so look through the rows before you save.</Warning>
      )}
      {!busy && !failed && !missing && coverage?.uncertain && <Warning>{coverage.text}</Warning>}

      {working ? (
        <AiProgress
          stage={ai.stage}
          startedAt={startedAt}
          onCancel={close}
        />
      ) : loading ? (
        <LoadingProgress
          startedAt={startedAt}
          label={`Looking through every saved page of ${page.site}…`}
          onCancel={close}
        />
      ) : parseError ? (
        <p className="min-h-0 overflow-auto p-4 text-muted-foreground wrap-anywhere select-text">
          This page could not be parsed ({parseError}), so there is nothing to make a view from.
        </p>
      ) : ai.status === "declined" ? (
        <div role="status" className="min-h-0 flex-1 overflow-auto p-4 select-text">
          <AssistantMarkdown compact text={ai.reason} onOpenUrl={(url) => research.openBrowse(url)} />
        </div>
      ) : ai.status === "failed" ? (
        <div role="alert" className="flex min-h-0 flex-1 items-start gap-2 overflow-auto p-4 text-warning-foreground select-text">
          <AlertTriangle className="mt-px size-3.5 shrink-0" aria-hidden="true" />
          <p className="min-w-0 wrap-anywhere">{ai.reason}</p>
        </div>
      ) : failed || missing ? (
        <p className="min-h-0 overflow-auto p-4 text-muted-foreground wrap-anywhere select-text">
          {failed
            ? `Could not work this out: ${errorText(failed)}`
            : "The view your AI made has no rows for this page."}
        </p>
      ) : (
        <DataTable
          label="Everything like the highlight"
          rows={rows}
          columns={columns}
          rowKey={(row) => String(row.index)}
          selectedKey={picked ? "0" : null}
        />
      )}
    </section>
  );
}
