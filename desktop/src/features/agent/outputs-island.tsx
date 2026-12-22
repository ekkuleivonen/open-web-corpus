import { AlertTriangle, ArrowUpRight, BarChart3, ChevronDown, Globe, Layers, SquareTerminal, Table2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type { AgentOutputs } from "@/features/agent/state";
import { count } from "@/lib/text";

export type OutputsIslandProps = {
  outputs: AgentOutputs;
  onJumpTo: (itemId: string) => void;
  onOpenSql: (sql: string) => void;
};

function visualKindLabel(kind: "chart" | "map" | "table"): string {
  if (kind === "chart") return "Chart";
  if (kind === "map") return "Map";
  return "Table";
}

function VisualKindIcon({ kind }: { kind: "chart" | "map" | "table" }) {
  if (kind === "map") return <Globe className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />;
  if (kind === "table") return <Table2 className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />;
  return <BarChart3 className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />;
}

export function OutputsIsland({ outputs, onJumpTo, onOpenSql }: OutputsIslandProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  const totalCount = outputs.visuals.length + outputs.sqls.length;

  useEffect(() => {
    if (!open) return;
    function onPointerDown(event: MouseEvent) {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    }
    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  if (totalCount === 0) return null;

  const summaryParts: string[] = [];
  if (outputs.visuals.length > 0) {
    summaryParts.push(count(outputs.visuals.length, "visual"));
  }
  if (outputs.sqls.length > 0) {
    summaryParts.push(`${outputs.sqls.length} SQL`);
  }
  const summaryDetail = summaryParts.join(" · ");

  return (
    <div ref={rootRef} className="pointer-events-auto relative">
      <Button
        type="button"
        size="xs"
        variant="outline"
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={`Outputs: ${summaryDetail}`}
        onClick={() => setOpen((current) => !current)}
        className="h-7 rounded-full border-border bg-popover/95 px-2.5 text-xs shadow-sm backdrop-blur-xs"
      >
        <Layers className="size-3.5 text-muted-foreground" aria-hidden="true" />
        <span>Outputs</span>
        <span className="rounded-full bg-accent px-1.5 py-0 text-[11px] font-medium text-muted-foreground tabular-nums">
          {totalCount}
        </span>
        <ChevronDown
          className={`size-3.5 text-muted-foreground transition-transform ${open ? "rotate-180" : ""}`}
          aria-hidden="true"
        />
      </Button>

      {open && (
        <div
          role="dialog"
          aria-label="Outputs"
          className="absolute top-9 right-0 z-30 flex max-h-[min(28rem,70vh)] w-80 flex-col overflow-hidden rounded-lg border bg-popover text-popover-foreground shadow-lg"
        >
          <div className="overflow-y-auto p-2">
            {outputs.visuals.length > 0 && (
              <div className="mb-2 last:mb-0">
                <p className="px-2 py-1 text-[11px] font-medium text-muted-foreground">Visuals</p>
                <ul className="space-y-0.5">
                  {outputs.visuals.map((entry) => (
                    <li key={entry.itemId} className="flex items-center gap-1 rounded-md hover:bg-accent/70">
                      <button
                        type="button"
                        onClick={() => {
                          onJumpTo(entry.itemId);
                          setOpen(false);
                        }}
                        className="flex min-w-0 flex-1 items-start gap-2 px-2 py-1.5 text-left text-xs"
                      >
                        <VisualKindIcon kind={entry.kind} />
                        <span className="min-w-0 flex-1">
                          <span className="line-clamp-2 font-medium text-foreground">{entry.title}</span>
                          <span className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                            <span>{visualKindLabel(entry.kind)}</span>
                            <span aria-hidden="true">·</span>
                            <span className="tabular-nums">{count(entry.rows, "row")}</span>
                            {entry.uncertain && (
                              <>
                                <span aria-hidden="true">·</span>
                                <span className="inline-flex items-center gap-0.5 text-warning-foreground">
                                  <AlertTriangle className="size-3" aria-hidden="true" />
                                  Partial
                                </span>
                              </>
                            )}
                          </span>
                        </span>
                      </button>
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        aria-label={`Open SQL for ${entry.title}`}
                        title="Open in SQL"
                        onClick={() => {
                          onOpenSql(entry.sql);
                          setOpen(false);
                        }}
                        className="mr-1 shrink-0 text-muted-foreground hover:text-foreground"
                      >
                        <ArrowUpRight />
                      </Button>
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {outputs.sqls.length > 0 && (
              <div>
                <p className="px-2 py-1 text-[11px] font-medium text-muted-foreground">SQL queries</p>
                <ul className="space-y-0.5">
                  {outputs.sqls.map((entry) => (
                    <li key={entry.itemId} className="flex items-center gap-1 rounded-md hover:bg-accent/70">
                      <button
                        type="button"
                        onClick={() => {
                          onJumpTo(entry.itemId);
                          setOpen(false);
                        }}
                        className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left text-xs"
                      >
                        <SquareTerminal className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                        <span className="min-w-0 flex-1">
                          <span className="flex items-center gap-1.5">
                            <span className="shrink-0 text-[11px] font-medium text-foreground tabular-nums">
                              SQL #{entry.sqlNumber}
                            </span>
                            <span aria-hidden="true" className="shrink-0 text-[11px] text-muted-foreground">·</span>
                            <span className="truncate font-mono text-[11px] text-muted-foreground">
                              {entry.preview}
                            </span>
                          </span>
                          <span className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                            {entry.status === "running" ? (
                              <span>Running…</span>
                            ) : entry.status === "error" ? (
                              <span className="text-destructive-foreground">Failed</span>
                            ) : entry.status === "cancelled" ? (
                              <span>Cancelled</span>
                            ) : entry.totalRows !== null && entry.totalRows !== undefined ? (
                              <span className="tabular-nums">{count(entry.totalRows, "row")}</span>
                            ) : (
                              <span>Completed</span>
                            )}
                            {entry.uncertain && (
                              <>
                                <span aria-hidden="true">·</span>
                                <span className="inline-flex items-center gap-0.5 text-warning-foreground">
                                  <AlertTriangle className="size-3" aria-hidden="true" />
                                  Partial
                                </span>
                              </>
                            )}
                          </span>
                        </span>
                      </button>
                      {entry.query && (
                        <Button
                          type="button"
                          size="icon-xs"
                          variant="ghost"
                          aria-label={`Open SQL #${entry.sqlNumber}`}
                          title="Open in SQL"
                          onClick={() => {
                            onOpenSql(entry.query);
                            setOpen(false);
                          }}
                          className="mr-1 shrink-0 text-muted-foreground hover:text-foreground"
                        >
                          <ArrowUpRight />
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
