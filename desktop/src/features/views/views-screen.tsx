import { Check, Copy, Pencil, Plus, SquareTerminal, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { selectedViewName, useOpenQuery } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { AgentIcon } from "@/components/icons/agent-icon";
import { EmptyState, Screen } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Timestamp } from "@/components/timestamp";
import { Button, RefreshButton } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { useStatus } from "@/features/peer/queries";
import { SqlCode } from "@/features/query/sql-code";
import { useDeleteView, useViews } from "@/features/views/queries";
import { ViewForm } from "@/features/views/view-form";
import {
  buildViewAgentContext,
  parseRestrictDeleteError,
  stripViewSchema,
  summaryLine,
  viewPreviewSql,
} from "@/features/views/view-helpers";
import type { Scope, ViewInfo } from "@/lib/control";
import { copyText } from "@/lib/native";
import { formatDataType } from "@/lib/sql";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { cn } from "cn";

type DetailMode = "explore" | "create" | "edit";

type DeleteConfirmation = {
  name: string;
  cascade: boolean;
  dependents: string[];
};

export function ViewsScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { generation, peer } = status.data;
  const scope = { generation, networkId: peer.networkId };
  return <ViewsWorkspace scope={scope} />;
}

export function ViewsWorkspace({ scope }: { scope: Scope }) {
  const research = useOptionalResearch();
  const openQuery = useOpenQuery("/views", scope);
  const viewsQuery = useViews(scope);
  const deleteView = useDeleteView(scope);
  const requestedView = useStore(selectedViewName);

  const views = [...(viewsQuery.data ?? [])].sort((a, b) => a.name.localeCompare(b.name));
  const [filter, setFilter] = useState("");
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [mode, setMode] = useState<DetailMode>("explore");
  const [copiedSql, setCopiedSql] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleteConfirm, setDeleteConfirm] = useState<DeleteConfirmation | null>(null);

  useEffect(() => {
    if (!requestedView) return;
    setSelectedName(stripViewSchema(requestedView));
    setMode("explore");
    setDeleteError(null);
    setDeleteConfirm(null);
    selectedViewName.set(null);
  }, [requestedView]);

  useEffect(() => {
    if (!copiedSql) return;
    const timer = window.setTimeout(() => setCopiedSql(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copiedSql]);

  const query = filter.trim().toLowerCase();
  const filteredViews = query
    ? views.filter(
        (view) =>
          view.name.toLowerCase().includes(query) ||
          view.description.toLowerCase().includes(query) ||
          view.columns.some((col) => col.name.toLowerCase().includes(query)),
      )
    : views;

  const activeName =
    selectedName && views.some((view) => view.name === selectedName)
      ? selectedName
      : views[0]?.name ?? null;
  const selectedView = activeName ? views.find((view) => view.name === activeName) ?? null : null;

  function selectView(name: string) {
    setSelectedName(stripViewSchema(name));
    setMode("explore");
    setDeleteError(null);
    setDeleteConfirm(null);
  }

  function startCreate() {
    setMode("create");
    setDeleteError(null);
    setDeleteConfirm(null);
  }

  function startEdit() {
    if (!selectedView) return;
    setMode("edit");
    setDeleteError(null);
    setDeleteConfirm(null);
  }

  function promptDelete(view: ViewInfo) {
    setDeleteError(null);
    const dependents = [...new Set(view.used_by.map(stripViewSchema).filter(Boolean))];
    setDeleteConfirm({
      name: view.name,
      cascade: dependents.length > 0,
      dependents,
    });
  }

  async function confirmDelete(confirmation: DeleteConfirmation) {
    setDeleteError(null);
    try {
      await deleteView.mutateAsync({ name: confirmation.name, cascade: confirmation.cascade });
      setDeleteConfirm(null);
      setSelectedName(null);
      setMode("explore");
    } catch (caught: unknown) {
      const message = caught instanceof Error ? caught.message : String(caught);
      if (!confirmation.cascade) {
        const dependents = parseRestrictDeleteError(confirmation.name, message);
        if (dependents !== null) {
          setDeleteConfirm({
            name: confirmation.name,
            cascade: true,
            dependents,
          });
          return;
        }
      }
      setDeleteConfirm(null);
      setDeleteError(message);
    }
  }

  return (
    <Screen
      title="Views"
      subtitle={views.length > 0 ? count(views.length, "view") : undefined}
      actions={
        <>
          <RefreshButton busy={viewsQuery.isFetching} onClick={() => void viewsQuery.refetch()} />
          <Button size="sm" variant="outline" onClick={startCreate}>
            <Plus />
            New view
          </Button>
        </>
      }
    >
      <div className="flex min-h-0 flex-1">
        <aside aria-label="Fleet views" className="flex w-64 shrink-0 flex-col border-r bg-sidebar">
          {views.length > 0 && (
            <div className="border-b p-2">
              <Input
                type="search"
                aria-label="Filter views"
                placeholder="Filter views"
                value={filter}
                onChange={(event) => setFilter(event.target.value)}
                className="h-7 text-xs"
              />
            </div>
          )}

          {viewsQuery.isError && (
            <p role="alert" className="border-b px-3 py-2 text-xs text-destructive-foreground select-text">
              Could not load views: {String(viewsQuery.error)}
            </p>
          )}

          <div className="min-h-0 flex-1 overflow-auto py-1">
            {viewsQuery.isPending ? (
              <p className="px-3 py-4 text-xs text-muted-foreground">Loading views…</p>
            ) : filteredViews.length === 0 ? (
              <p className="px-3 py-4 text-xs text-muted-foreground">
                {views.length === 0 ? "No views yet." : "No views match."}
              </p>
            ) : (
              <ul>
                {filteredViews.map((view) => {
                  const isSelected = mode !== "create" && selectedView?.name === view.name;
                  const summary = summaryLine(view.description);
                  return (
                    <li key={view.name}>
                      <button
                        type="button"
                        onClick={() => selectView(view.name)}
                        aria-current={isSelected ? "true" : undefined}
                        className={cn(
                          "flex w-full flex-col gap-0.5 px-3 py-2 text-left transition-colors",
                          isSelected
                            ? "bg-selected text-foreground"
                            : "text-foreground/90 hover:bg-sidebar-row-hover",
                        )}
                      >
                        <div className="flex items-center gap-2">
                          <span className="type-telemetry min-w-0 flex-1 truncate text-[12px] font-medium">
                            views.{view.name}
                          </span>
                          {view.error ? (
                            <span
                              title={view.error}
                              aria-label={`Broken view views.${view.name}`}
                              className="inline-block size-1.5 shrink-0 rounded-[1.5px] bg-destructive"
                            />
                          ) : (
                            <span className="type-telemetry shrink-0 text-[11px] text-muted-foreground">
                              {view.columns.length}
                            </span>
                          )}
                        </div>
                        {summary && (
                          <span className="truncate text-[11px] text-sidebar-muted-foreground">{summary}</span>
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </aside>

        <section className="flex min-w-0 flex-1 flex-col overflow-auto">
          {mode === "create" ? (
            <div className="flex min-h-0 flex-1 flex-col">
              <div className="border-b px-6 py-3.5">
                <h2 className="text-[14px] font-semibold tracking-[-0.01em] text-foreground">New view</h2>
              </div>
              <div className="w-full max-w-3xl px-6 py-5">
                <ViewForm
                  key="create-view"
                  scope={scope}
                  mode="create"
                  onSaved={(saved) => {
                    setSelectedName(saved.name);
                    setMode("explore");
                  }}
                  onCancel={() => setMode("explore")}
                />
              </div>
            </div>
          ) : mode === "edit" && selectedView ? (
            <div className="flex min-h-0 flex-1 flex-col">
              <div className="border-b px-6 py-3.5">
                <h2 className="type-telemetry text-[14px] font-semibold text-foreground">
                  Edit views.{selectedView.name}
                </h2>
              </div>
              <div className="w-full max-w-3xl px-6 py-5">
                <ViewForm
                  key={`edit-${selectedView.name}`}
                  scope={scope}
                  mode="edit"
                  initialName={selectedView.name}
                  initialSql={selectedView.sql}
                  initialDescription={selectedView.description}
                  initialColumns={selectedView.columns}
                  initialUses={selectedView.uses}
                  initialUsedBy={selectedView.used_by}
                  initialError={selectedView.error}
                  onSaved={(saved) => {
                    setSelectedName(saved.name);
                    setMode("explore");
                  }}
                  onCancel={() => setMode("explore")}
                />
              </div>
            </div>
          ) : selectedView ? (
            <div className="flex min-h-0 flex-1 flex-col">
              <div className="flex flex-wrap items-center justify-between gap-3 border-b px-6 py-3.5">
                <div className="flex min-w-0 items-baseline gap-2.5">
                  <h2 className="type-telemetry truncate text-[14px] font-semibold text-foreground select-text">
                    views.{selectedView.name}
                  </h2>
                  {selectedView.updated_at > 1 && (
                    <span className="type-telemetry shrink-0 text-[11px] text-muted-foreground">
                      <Timestamp value={new Date(selectedView.updated_at).toISOString()} short />
                    </span>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <Button
                    type="button"
                    size="xs"
                    onClick={() => openQuery(viewPreviewSql(selectedView.name))}
                  >
                    <SquareTerminal />
                    Open in SQL
                  </Button>
                  {research && (
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      onClick={() =>
                        research.openAgent({
                          contexts: [buildViewAgentContext(selectedView)],
                        })
                      }
                    >
                      <AgentIcon />
                      Ask Agent
                    </Button>
                  )}
                  <Button type="button" variant="outline" size="xs" onClick={startEdit}>
                    <Pencil />
                    Edit
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    disabled={deleteView.isPending}
                    onClick={() => promptDelete(selectedView)}
                    className="text-muted-foreground hover:text-destructive-foreground"
                  >
                    <Trash2 />
                    {deleteView.isPending ? "Deleting…" : "Delete"}
                  </Button>
                </div>
              </div>

              {deleteConfirm && deleteConfirm.name === selectedView.name && (
                <div
                  role="alert"
                  className="flex flex-wrap items-center justify-between gap-3 border-b border-destructive/35 bg-destructive/5 px-6 py-3 text-xs"
                >
                  <div className="min-w-0 space-y-0.5">
                    <p className="font-medium text-foreground">
                      Delete <span className="type-telemetry">views.{deleteConfirm.name}</span> across your fleet?
                    </p>
                    {deleteConfirm.cascade && deleteConfirm.dependents.length > 0 && (
                      <p className="text-destructive-foreground">
                        Used by{" "}
                        <span className="type-telemetry">
                          {deleteConfirm.dependents.map((dep) => `views.${dep}`).join(", ")}
                        </span>
                        . Deleting will also remove these dependent views.
                      </p>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      disabled={deleteView.isPending}
                      onClick={() => setDeleteConfirm(null)}
                    >
                      Cancel
                    </Button>
                    <Button
                      type="button"
                      variant="destructive"
                      size="xs"
                      disabled={deleteView.isPending}
                      onClick={() => void confirmDelete(deleteConfirm)}
                    >
                      {deleteView.isPending
                        ? "Deleting…"
                        : deleteConfirm.cascade
                          ? "Delete with dependents"
                          : "Delete view"}
                    </Button>
                  </div>
                </div>
              )}

              {deleteError && (
                <p
                  role="alert"
                  className="border-b border-destructive/35 bg-destructive/5 px-6 py-2.5 text-xs text-destructive-foreground select-text"
                >
                  Could not delete view: {deleteError}
                </p>
              )}

              {selectedView.error && (
                <div
                  role="alert"
                  className="space-y-1 border-b border-destructive/35 bg-destructive/5 px-6 py-2.5 text-xs"
                >
                  <div className="font-medium text-destructive-foreground">
                    <StateLabel tone="error">Broken view</StateLabel>
                  </div>
                  <p className="font-mono text-[11.5px] text-destructive-foreground wrap-anywhere whitespace-pre-wrap select-text">
                    {selectedView.error}
                  </p>
                </div>
              )}

              <div className="divide-y">
                {selectedView.description.trim() && (
                  <section className="space-y-2 px-6 py-4">
                    <h3 className="type-label">Description</h3>
                    <AssistantMarkdown
                      text={selectedView.description}
                      compact
                      onOpenUrl={(url, newResearch) => research?.openBrowse(url, { newResearch })}
                      onOpenSql={(snippet, newResearch) =>
                        research ? research.openSql(snippet, { newResearch }) : openQuery(snippet)
                      }
                    />
                  </section>
                )}

                <section className="space-y-2.5 px-6 py-4">
                  <div className="flex items-baseline gap-2">
                    <h3 className="type-label">Schema</h3>
                    <span className="type-telemetry text-[11px] text-muted-foreground">
                      {count(selectedView.columns.length, "column")}
                    </span>
                  </div>
                  {selectedView.columns.length > 0 ? (
                    <table className="w-full border-collapse text-xs">
                      <thead>
                        <tr className="font-mono text-[10px] tracking-[0.07em] uppercase text-muted-foreground">
                          <th className="pb-1.5 pr-4 text-left font-medium">Column</th>
                          <th className="pb-1.5 pr-4 text-left font-medium">Type</th>
                          <th className="pb-1.5 text-left font-medium">Description</th>
                        </tr>
                      </thead>
                      <tbody>
                        {selectedView.columns.map((column) => (
                          <tr key={column.name} className="border-t">
                            <td className="type-telemetry py-1.5 pr-4 text-foreground select-text">{column.name}</td>
                            <td
                              className="type-telemetry py-1.5 pr-4 text-[11.5px] text-muted-foreground"
                              title={column.data_type}
                            >
                              {formatDataType(column.data_type)}
                            </td>
                            <td className="py-1.5 text-foreground/85">
                              {column.description || <span className="text-muted-foreground">—</span>}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  ) : (
                    <p className="text-xs text-muted-foreground">No inferred columns available.</p>
                  )}
                </section>

                <section className="space-y-2.5 px-6 py-4">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="type-label">SQL</h3>
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      onClick={() => {
                        copyText(selectedView.sql);
                        setCopiedSql(true);
                      }}
                      className="text-muted-foreground hover:text-foreground"
                    >
                      {copiedSql ? <Check className="size-3" /> : <Copy className="size-3" />}
                      {copiedSql ? "Copied" : "Copy"}
                    </Button>
                  </div>
                  <SqlCode
                    sql={selectedView.sql}
                    className="rounded-lg border border-border/60 bg-panel px-3.5 py-2.5"
                  />
                </section>

                {(selectedView.uses.length > 0 || selectedView.used_by.length > 0) && (
                  <section className="space-y-2.5 px-6 py-4">
                    <h3 className="type-label">Dependencies</h3>
                    <div className="space-y-2 text-xs">
                      {selectedView.uses.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="type-label mr-1">Uses</span>
                          {selectedView.uses.map((dep) => {
                            const target = stripViewSchema(dep);
                            return (
                              <button
                                key={target}
                                type="button"
                                onClick={() => selectView(target)}
                                className="type-tag text-foreground transition-colors hover:bg-accent"
                              >
                                views.{target}
                              </button>
                            );
                          })}
                        </div>
                      )}
                      {selectedView.used_by.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="type-label mr-1">Used by</span>
                          {selectedView.used_by.map((dep) => {
                            const target = stripViewSchema(dep);
                            return (
                              <button
                                key={target}
                                type="button"
                                onClick={() => selectView(target)}
                                className="type-tag text-foreground transition-colors hover:bg-accent"
                              >
                                views.{target}
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  </section>
                )}
              </div>
            </div>
          ) : (
            <EmptyState>
              <div className="space-y-3">
                <p>{viewsQuery.isPending ? "Loading views…" : "No views yet."}</p>
                {!viewsQuery.isPending && (
                  <Button size="xs" variant="outline" onClick={startCreate}>
                    <Plus />
                    New view
                  </Button>
                )}
              </div>
            </EmptyState>
          )}
        </section>
      </div>
    </Screen>
  );
}
