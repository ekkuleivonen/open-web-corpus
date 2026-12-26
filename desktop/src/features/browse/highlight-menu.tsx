import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Layers, Plus } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import type { ResearchContextValue } from "@/app/research";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { agentBridge } from "@/features/agent/bridge";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { runOneShot } from "@/features/agent/one-shot";
import { type SelectionsPage, buildSqlContextChip, toPromptContexts } from "@/features/agent/state";
import { useSaveView, useViews } from "@/features/views/queries";
import { type Scope, type Value, type ViewInfo, control } from "@/lib/control";
import { count } from "@/lib/text";
import { formatSqlCoverage } from "./history";
import { Panel } from "./panel";
import type { Pick } from "./selection";
import { useHighlight } from "./use-highlight";
import {
  type ViewProposal,
  lostRowsSql,
  previewCountSql,
  previewSql,
  proposalContexts,
  proposalPrompt,
  readViewProposal,
  saveRequest,
  viewChoices,
} from "./view-proposal";

type Step =
  | { kind: "menu" }
  | { kind: "views" }
  | { kind: "working"; view: ViewInfo | null; queries: number }
  | { kind: "proposal"; view: ViewInfo | null; proposal: ViewProposal }
  | { kind: "none"; view: ViewInfo | null; reason: string };

function cellText(value: Value): string {
  if (value === null) return "—";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

function useRows(scope: Scope, sql: string, enabled = true) {
  return useQuery({
    queryKey: ["browse", "view-proposal", scope.generation, scope.networkId, sql],
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
    networkMode: "always",
    staleTime: 60_000,
    retry: false,
    enabled,
  });
}

function Proposal({
  scope,
  view,
  proposal,
  onOpenSql,
  onOpenUrl,
}: {
  scope: Scope;
  view: ViewInfo | null;
  proposal: ViewProposal;
  onOpenSql: (sql: string) => void;
  onOpenUrl: (url: string) => void;
}) {
  const { sql } = proposal;
  const [name, setName] = useState(proposal.name);
  const save = useSaveView(scope);
  const rows = useRows(scope, previewSql(sql));
  const columns = rows.data?.columns ?? [];
  const total = useRows(scope, previewCountSql(sql, columns), rows.isSuccess);
  const oldColumns = view?.columns.map((column) => column.name) ?? [];
  const lost = oldColumns.filter((column) => !columns.includes(column));
  const kept = oldColumns.filter((column) => columns.includes(column));
  const added = columns.filter((column) => !oldColumns.includes(column));
  const changed = useRows(scope, lostRowsSql(view?.name ?? "", sql, kept), rows.isSuccess && kept.length > 0);
  const [found, pages] = (total.data?.rows[0] ?? []).map(Number);
  const lostRows = Number(changed.data?.rows[0]?.[0] ?? 0);
  const coverage = formatSqlCoverage([rows.data, total.data, changed.data]);
  const failed = [rows, total, changed].find((query) => query.isError)?.error ?? null;
  const checked = rows.isSuccess && total.isSuccess && (kept.length === 0 || changed.isSuccess);

  if (save.isSuccess) {
    return (
      <>
        <p>Saved views.{save.data.name}</p>
        <Button type="button" size="sm" className="w-full" onClick={() => onOpenSql(`SELECT * FROM views.${save.data.name} LIMIT 100`)}>
          Open in SQL
        </Button>
      </>
    );
  }

  return (
    <>
      {proposal.description && (
        <div className="text-muted-foreground select-text">
          <AssistantMarkdown compact text={proposal.description} onOpenUrl={onOpenUrl} />
        </div>
      )}
      {rows.isPending ? (
        <p role="status" className="flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          Loading rows…
        </p>
      ) : rows.isSuccess ? (
        <div className="overflow-x-auto rounded-md border">
          <table aria-label="View preview" className="w-full text-left">
            <thead className="bg-table-header">
              <tr>
                {columns.map((column) => (
                  <th key={column} className="border-b px-2 py-1 font-mono text-[10.5px] font-medium text-muted-foreground">
                    {column}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.data.rows.map((row, index) => (
                <tr key={index}>
                  {row.map((value, column) => (
                    <td key={column} title={cellText(value)} className="max-w-32 truncate border-b px-2 py-1 select-text">
                      {cellText(value)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
      {total.isSuccess && (
        <p className="text-muted-foreground">
          {count(found, "row")}
          {total.data.rows[0]?.[1] != null && ` from ${count(pages, "page")}`}
          {view && added.length > 0 && ` · adds ${added.join(", ")}`}
        </p>
      )}
      {checked && view && (lost.length > 0 || lostRows > 0) && (
        <p className="text-warning-foreground">
          {lost.length > 0 && `Loses ${lost.join(", ")}. `}
          {lostRows > 0 && `${count(lostRows, "different row")} from before would change or disappear.`}
        </p>
      )}
      {coverage?.uncertain && <p className="text-warning-foreground">{coverage.text}</p>}
      {(failed ?? save.error) && (
        <p role="alert" className="text-destructive-foreground wrap-anywhere select-text">
          {(failed ?? save.error)?.message}
        </p>
      )}
      <form
        className="flex items-center gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          save.mutate(saveRequest(proposal, name, view, columns));
        }}
      >
        {!view && (
          <Input
            aria-label="View name"
            placeholder="view_name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            className="h-7 min-w-0 flex-1 font-mono text-xs"
          />
        )}
        <Button
          type="submit"
          size="sm"
          className={view ? "w-full" : undefined}
          disabled={!checked || found === 0 || save.isPending || (!view && !name.trim())}
        >
          {save.isPending ? "Saving…" : view ? "Update view" : "Create view"}
        </Button>
      </form>
    </>
  );
}

function HighlightPanel({
  scope,
  page,
  pick,
  research,
  keep,
  onClose,
}: {
  scope: Scope;
  page: SelectionsPage;
  pick: Pick;
  research: ResearchContextValue;
  keep: RefObject<boolean>;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const [step, setStep] = useState<Step>({ kind: "menu" });
  const stop = useRef<(() => void) | null>(null);
  const choices = viewChoices(useViews(scope).data ?? [], page.site);
  useEffect(() => () => stop.current?.(), []);

  function propose(view: ViewInfo | null) {
    keep.current = true;
    setStep({ kind: "working", view, queries: 0 });
    stop.current = runOneShot({
      queryClient,
      scope,
      preferredHarnessId: research.active.agent.harnessId,
      name: "view-proposal",
      startSession: agentBridge.startViewProposal,
      send: (sessionId) =>
        agentBridge.prompt(sessionId, proposalPrompt(view), toPromptContexts(proposalContexts(page, pick.selections, view))),
      onProgress: (tab) =>
        setStep({ kind: "working", view, queries: tab.items.filter((item) => item.kind === "sql").length }),
      onDone: (tab) => {
        const proposal = readViewProposal(tab);
        setStep(typeof proposal === "string" ? { kind: "none", view, reason: proposal } : { kind: "proposal", view, proposal });
      },
      onFailed: (reason) => setStep({ kind: "none", view, reason }),
    });
  }

  function openChat(view: ViewInfo | null, sql?: string) {
    const contexts = proposalContexts(page, pick.selections, view);
    onClose();
    research.openAgent({ contexts: sql ? [...contexts, buildSqlContextChip({ sql })] : contexts });
  }

  if (step.kind === "menu") {
    return (
      <Panel anchor={pick.anchor} width={292} onClose={onClose}>
        <div className="flex items-center gap-1">
          <Button type="button" size="xs" variant="ghost" onClick={() => propose(null)}>
            <Plus />
            New view
          </Button>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            disabled={choices.length === 0}
            onClick={() => {
              keep.current = true;
              setStep({ kind: "views" });
            }}
          >
            <Layers />
            Add to view
          </Button>
          <Button type="button" size="xs" variant="ghost" onClick={() => openChat(null)}>
            <AgentIcon />
            Add to chat
          </Button>
        </div>
      </Panel>
    );
  }

  if (step.kind === "views") {
    return (
      <Panel title="Add to view" anchor={pick.anchor} width={280} onClose={onClose}>
        <ul className="max-h-56 overflow-y-auto">
          {choices.map(({ view, blocked }) => (
            <li key={view.name}>
              <button
                type="button"
                disabled={blocked !== null}
                onClick={() => propose(view)}
                className="w-full truncate rounded-md px-2 py-1.5 text-left font-mono text-[11.5px] hover:bg-accent disabled:text-muted-foreground"
              >
                {blocked ? `${view.name} (${blocked})` : view.name}
              </button>
            </li>
          ))}
        </ul>
      </Panel>
    );
  }

  const { view } = step;
  return (
    <Panel
      title={view ? `Add to views.${view.name}` : "New view"}
      anchor={pick.anchor}
      width={step.kind === "proposal" ? 440 : 312}
      onClose={onClose}
    >
      {step.kind === "working" ? (
        <p role="status" className="flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          {step.queries > 0 ? `Checking pages · ${count(step.queries, "query", "queries")}` : "Reading the page…"}
        </p>
      ) : step.kind === "proposal" ? (
        <Proposal
          scope={scope}
          view={view}
          proposal={step.proposal}
          onOpenUrl={(url) => research.openBrowse(url)}
          onOpenSql={(sql) => {
            onClose();
            research.openSql(sql, { run: true });
          }}
        />
      ) : (
        <div role="alert" className="select-text">
          <AssistantMarkdown compact text={step.reason} onOpenUrl={(url) => research.openBrowse(url)} />
        </div>
      )}
      {step.kind !== "working" && (
        <Button
          type="button"
          size="xs"
          variant="ghost"
          className="text-muted-foreground"
          onClick={() => openChat(view, step.kind === "proposal" ? step.proposal.sql : undefined)}
        >
          <AgentIcon />
          Continue in chat
        </Button>
      )}
    </Panel>
  );
}

export function HighlightMenu({
  content,
  row,
  onRowDone,
  ...rest
}: {
  scope: Scope;
  page: SelectionsPage;
  research: ResearchContextValue;
  content: RefObject<HTMLElement | null>;
  row: Pick | null;
  onRowDone: () => void;
}) {
  const keep = useRef(false);
  const { pick, drop } = useHighlight(content, keep);
  const current = pick ?? row;
  if (!current) return null;
  return (
    <HighlightPanel
      key={JSON.stringify(current.selections)}
      {...rest}
      pick={current}
      keep={keep}
      onClose={() => {
        keep.current = false;
        drop();
        onRowDone();
      }}
    />
  );
}
