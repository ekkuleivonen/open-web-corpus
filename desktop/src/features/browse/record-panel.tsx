import { useQuery } from "@tanstack/react-query";
import { useEffect, useEffectEvent, useState } from "react";
import { useResearch } from "@/app/research";
import type { Research } from "@/app/research-state";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { AssistantMarkdown } from "@/features/agent/markdown";
import type { AgentViewApprovalItem } from "@/features/agent/state";
import { useViews } from "@/features/views/queries";
import { control, type Scope, type Value } from "@/lib/control";
import { count } from "@/lib/text";
import { formatSqlCoverage } from "./history";
import { CommentBox, Panel } from "./panel";
import { type Anchor, lostRowsSql, previewCountSql, previewSql, recordPhase } from "./record";

function cellText(value: Value): string {
  if (value === null) return "—";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

function useRows(scope: Scope, sql: string, enabled = true) {
  return useQuery({
    queryKey: ["browse", "record", scope.generation, scope.networkId, sql],
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
    networkMode: "always",
    staleTime: 60_000,
    retry: false,
    enabled,
  });
}

function RecordPreview({
  scope,
  proposal,
  target,
  onSave,
}: {
  scope: Scope;
  target: string | null;
  proposal: AgentViewApprovalItem;
  onSave: () => void;
}) {
  const sql = proposal.sql ?? "";
  const views = useViews(scope);
  const existing = views.data?.find((view) => view.name === proposal.name);
  const rows = useRows(scope, previewSql(sql), sql !== "");
  const columns = rows.data?.columns ?? [];
  const total = useRows(scope, previewCountSql(sql, columns), rows.isSuccess);
  const oldColumns = existing?.columns.map((column) => column.name) ?? [];
  const lost = oldColumns.filter((name) => !columns.includes(name));
  const kept = oldColumns.filter((name) => columns.includes(name));
  const added = columns.filter((name) => !oldColumns.includes(name));
  const before = useRows(scope, `SELECT count(*) AS total FROM views.${proposal.name}`, existing !== undefined);
  const changed = useRows(scope, lostRowsSql(proposal.name, sql, kept), rows.isSuccess && kept.length > 0);
  const [found, pages] = (total.data?.rows[0] ?? []).map(Number);
  const had = before.data ? Number(before.data.rows[0]?.[0]) : null;
  const lostRows = Number(changed.data?.rows[0]?.[0] ?? 0);
  const coverage = formatSqlCoverage([rows.data, total.data, before.data, changed.data]);
  const compared = !existing || (before.isSuccess && (kept.length === 0 || changed.isSuccess));
  const failed = [views, total, before, changed].find((query) => query.isError);
  const checked = rows.isSuccess && total.isSuccess && views.isSuccess && compared && !failed;
  const warned = rows.isSuccess && (lost.length > 0 || lostRows > 0);

  return (
    <>
      {rows.isError ? (
        <p role="alert" className="text-destructive-foreground wrap-anywhere select-text">
          Could not run the proposed SQL: {rows.error.message}
        </p>
      ) : rows.isPending ? (
        <p role="status" className="flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          Loading rows…
        </p>
      ) : (
        <div className="overflow-x-auto rounded-md border">
          <table aria-label="Record preview" className="w-full text-left">
            <thead className="bg-table-header">
              <tr>
                {columns.map((column) => (
                  <th
                    key={column}
                    title={proposal.columnDescriptions?.[column]}
                    className="border-b px-2 py-1 font-mono text-[10.5px] font-medium text-muted-foreground"
                  >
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
      )}
      {total.isSuccess && (
        <p className="text-muted-foreground">
          {count(found, "row")}
          {total.data.rows[0]?.[1] != null && ` from ${count(pages, "page")}`}
          {had !== null && `, ${had === found ? "as before" : `was ${had}`}`}
        </p>
      )}
      {coverage?.uncertain && <p className="text-warning-foreground">{coverage.text}</p>}
      {target !== null && target !== proposal.name && (
        <p className="text-warning-foreground">This does not add to views.{target}, which you chose.</p>
      )}
      {existing && (
        <p className={warned ? "text-warning-foreground" : "text-muted-foreground"}>
          Updates views.{proposal.name} on all your computers.
          {rows.isSuccess && added.length > 0 && ` Adds ${added.join(", ")}.`}
          {rows.isSuccess && lost.length > 0 && ` Loses ${lost.join(", ")}.`}
          {lostRows > 0 && ` ${count(lostRows, "different row")} from before would change or disappear.`}
        </p>
      )}
      {checked && found === 0 && <p className="text-warning-foreground">It finds no rows, so there is nothing to save.</p>}
      {failed && (
        <p role="alert" className="text-destructive-foreground wrap-anywhere select-text">
          Could not finish checking this view: {failed.error?.message}
        </p>
      )}
      {proposal.error && (
        <p role="alert" className="text-destructive-foreground">
          {proposal.error}
        </p>
      )}
      <Button
        type="button"
        size="sm"
        className="w-full"
        disabled={!checked || found === 0 || proposal.decision !== "pending"}
        onClick={onSave}
      >
        {proposal.decision === "approving" ? "Saving…" : !checked && !failed && !rows.isError ? "Checking…" : existing ? "Update view" : "Save view"}
      </Button>
    </>
  );
}

export function RecordPanel({
  scope,
  research,
  target,
  anchor,
  onHide,
}: {
  scope: Scope;
  research: Research;
  target: string | null;
  anchor: Anchor | null;
  onHide: () => void;
}) {
  const {
    openBrowse,
    openSql,
    selectResearch,
    closeResearch,
    sendAgentPrompt,
    respondAgentPermission,
  } = useResearch();
  const { agent, id } = research;
  const phase = recordPhase(agent);
  const [comment, setComment] = useState("");
  const [change, setChange] = useState<string | null>(null);
  const idle = agent.sessionStatus !== "starting" && agent.sessionStatus !== "streaming";
  const saved = phase.kind === "saved";

  const sendChange = useEffectEvent((text: string) => {
    setChange(null);
    void sendAgentPrompt(id, text);
  });
  useEffect(() => {
    if (change !== null && idle) sendChange(change);
  }, [change, idle]);

  const unasked = change !== null && phase.kind === "preview" && phase.proposal.decision === "pending" ? phase.proposal : null;
  const declineUnasked = useEffectEvent(async () => {
    if (!unasked || (await respondAgentPermission(id, unasked.requestId, false, unasked.sessionId))) return;
    setComment(change ?? "");
    setChange(null);
  });
  useEffect(() => {
    if (unasked?.requestId) void declineUnasked();
  }, [unasked?.requestId]);

  async function askForChange() {
    const text = comment.trim();
    if (!text) return;
    if (phase.kind === "preview") {
      const { requestId, sessionId } = phase.proposal;
      if (!(await respondAgentPermission(id, requestId, false, sessionId))) return;
    }
    setComment("");
    setChange(text);
  }

  const working = change !== null || phase.kind === "working";
  const title =
    working
      ? "Finding the record"
      : phase.kind === "preview"
        ? `views.${phase.proposal.name}`
        : saved
          ? `Saved views.${phase.name}`
          : phase.kind === "answer"
            ? "No view proposed"
            : phase.kind === "error"
              ? "Something went wrong"
              : "Connect an AI harness";
  const queries = phase.kind === "working" ? phase.queries : 0;

  return (
    <Panel
      title={title}
      anchor={anchor}
      width={working || saved ? 300 : 440}
      closeLabel={saved ? "Close" : working ? "Stop" : "Close without saving"}
      onClose={() => {
        if (!saved) closeResearch(id);
        onHide();
      }}
    >
      {working ? (
        <p role="status" className="flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          {queries > 0 ? `Checking pages · ${count(queries, "query", "queries")}` : "Reading the page…"}
        </p>
      ) : phase.kind === "preview" ? (
        <RecordPreview
          key={phase.proposal.id}
          scope={scope}
          proposal={phase.proposal}
          target={target}
          onSave={() => void respondAgentPermission(id, phase.proposal.requestId, true, phase.proposal.sessionId)}
        />
      ) : phase.kind === "answer" ? (
        <div className="max-h-60 overflow-y-auto select-text">
          <AssistantMarkdown
            compact
            text={phase.text}
            onOpenUrl={(url) => openBrowse(url)}
            onOpenSql={(sql) => openSql(sql)}
          />
        </div>
      ) : phase.kind === "error" ? (
        <p role="alert" className="text-destructive-foreground wrap-anywhere select-text">{phase.message}</p>
      ) : phase.kind === "noHarness" ? (
        <p className="text-muted-foreground">Install Claude Code, Codex, Antigravity or Pi and sign in, then send the request from Agent.</p>
      ) : (
        <Button
          type="button"
          size="sm"
          className="w-full"
          onClick={() => {
            onHide();
            openSql(`SELECT * FROM views.${phase.name} LIMIT 100`, { run: true });
          }}
        >
          Open in SQL
        </Button>
      )}

      {!working && (phase.kind === "preview" || phase.kind === "answer" || phase.kind === "error") && (
        <div className="flex items-end gap-2">
          <div className="min-w-0 flex-1">
            <CommentBox
              label="What to change"
              placeholder={phase.kind === "preview" ? "Or say what to change" : "Reply or say what to try"}
              value={comment}
              onChange={setComment}
              onSubmit={() => void askForChange()}
            />
          </div>
          <Button type="button" size="sm" variant="outline" disabled={!comment.trim()} onClick={() => void askForChange()}>
            Send
          </Button>
        </div>
      )}
      <Button
        type="button"
        size="xs"
        variant="ghost"
        className="text-muted-foreground"
        onClick={() => {
          onHide();
          selectResearch(id);
        }}
      >
        Open in Agent
      </Button>
    </Panel>
  );
}
