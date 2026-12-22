import { AlertTriangle, CheckCircle2, ShieldAlert, XCircle } from "lucide-react";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import type { AgentViewApprovalItem } from "@/features/agent/state";

export function ViewApprovalCard({
  item,
  onDecision,
}: {
  item: AgentViewApprovalItem;
  onDecision: (allow: boolean) => void;
}) {
  const isDelete = item.action === "delete";
  const busy = item.decision === "approving" || item.decision === "declining";
  const qualifiedName = item.name ? `views.${item.name}` : "views.<unnamed>";
  const columnEntries = item.columnDescriptions ? Object.entries(item.columnDescriptions) : [];

  return (
    <section
      id={item.id}
      aria-label={isDelete ? `Delete view approval for ${qualifiedName}` : `Save view approval for ${qualifiedName}`}
      className="rounded-2xl border bg-card p-4 text-xs"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <ShieldAlert
            className={`size-4 shrink-0 ${isDelete ? "text-destructive-foreground" : "text-warning-foreground"}`}
            aria-hidden="true"
          />
          <h3 className="text-[13.5px] font-semibold tracking-[-0.01em] text-foreground">
            {isDelete ? "Approve fleet view deletion" : "Approve fleet view save"}
          </h3>
          {isDelete ? (
            item.cascade ? (
              <span className="type-tag inline-flex items-center gap-1 text-destructive-foreground uppercase tracking-[0.06em]">
                <AlertTriangle className="size-3" aria-hidden="true" />
                Cascade delete
              </span>
            ) : (
              <span className="type-tag text-destructive-foreground uppercase tracking-[0.06em]">
                Delete view
              </span>
            )
          ) : (
            <span className="type-tag text-warning-foreground uppercase tracking-[0.06em]">
              Save view
            </span>
          )}
        </div>
        {item.decision === "approved" && (
          <span className="type-tag text-success-foreground uppercase tracking-[0.06em]">
            <CheckCircle2 className="size-3" aria-hidden="true" />
            Approved
          </span>
        )}
        {item.decision === "declined" && (
          <span className="type-tag text-muted-foreground uppercase tracking-[0.06em]">
            <XCircle className="size-3" aria-hidden="true" />
            Declined
          </span>
        )}
      </div>

      <dl className="mt-3 grid grid-cols-[max-content_1fr] items-baseline gap-x-4 gap-y-2 rounded-lg border border-border/60 bg-panel px-3.5 py-2.5">
        <div className="contents">
          <dt className="type-label">View</dt>
          <dd className="type-telemetry min-w-0 text-[12px] font-medium text-foreground wrap-anywhere select-text">
            {qualifiedName}
          </dd>
        </div>

        {!isDelete && item.description && (
          <div className="contents">
            <dt className="type-label">Description</dt>
            <dd className="min-w-0 text-[11.5px] leading-relaxed text-foreground whitespace-pre-wrap wrap-anywhere select-text">
              {item.description}
            </dd>
          </div>
        )}

        {!isDelete && item.sql && (
          <div className="contents">
            <dt className="type-label">SQL</dt>
            <dd className="min-w-0">
              <pre className="max-h-48 overflow-auto rounded border border-border/50 bg-background/60 px-2.5 py-2 font-mono text-[11px] leading-relaxed text-foreground whitespace-pre-wrap wrap-anywhere select-text">
                {item.sql}
              </pre>
            </dd>
          </div>
        )}

        {!isDelete && columnEntries.length > 0 && (
          <div className="contents">
            <dt className="type-label">Columns</dt>
            <dd className="min-w-0">
              <ul className="space-y-1">
                {columnEntries.map(([colName, colDesc]) => (
                  <li key={colName} className="text-[11.5px] text-foreground wrap-anywhere select-text">
                    <code className="font-mono text-[11px] text-foreground">{colName}</code>
                    <span className="text-muted-foreground"> — {colDesc}</span>
                  </li>
                ))}
              </ul>
            </dd>
          </div>
        )}
      </dl>

      {isDelete ? (
        <p
          className={`mt-2.5 text-[11px] leading-relaxed ${
            item.cascade ? "text-destructive-foreground" : "text-muted-foreground"
          }`}
        >
          {item.cascade
            ? `Cascade delete will remove ${qualifiedName} and every fleet view that depends on it across your fleet.`
            : `Deleting ${qualifiedName} removes it from your fleet. If other views depend on it, deletion will be refused.`}
        </p>
      ) : (
        <p className="mt-2.5 text-[11px] leading-relaxed text-muted-foreground">
          Fleet views are saved as plain read-only SQL definitions shared privately across your fleet.
        </p>
      )}

      {item.error && (
        <p role="alert" className="mt-2 text-destructive-foreground">
          {item.error}
        </p>
      )}

      {item.decision === "pending" && (
        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => onDecision(false)}
            className="text-muted-foreground hover:text-foreground"
          >
            Decline
          </Button>
          <Button
            type="button"
            size="xs"
            variant={isDelete ? "destructive" : "default"}
            onClick={() => onDecision(true)}
          >
            {isDelete ? "Approve & delete" : "Approve & save"}
          </Button>
        </div>
      )}

      {busy && (
        <p role="status" className="mt-3 flex items-center gap-2 text-muted-foreground">
          <LoadingTiles />
          <span>
            {item.decision === "approving"
              ? isDelete
                ? "Approving view deletion…"
                : "Approving view save…"
              : isDelete
                ? "Declining view deletion…"
                : "Declining view save…"}
          </span>
        </p>
      )}
    </section>
  );
}
