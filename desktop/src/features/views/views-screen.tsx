import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Check, Copy, Layers, Pencil, Plus, SquareTerminal, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { selectedViewName, useOpenQuery } from "@/app/session";
import { useOptionalTabs } from "@/app/tabs";
import { AgentIcon } from "@/components/icons/agent-icon";
import { EmptyState, Screen } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import { Button, RefreshButton } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { useKnownPeers } from "@/features/peer/fleet";
import { useStatus } from "@/features/peer/queries";
import { useDeleteView, useViews } from "@/features/views/queries";
import { ViewForm } from "@/features/views/view-form";
import {
  buildViewAgentContext,
  extractDependentViews,
  stripViewSchema,
  summaryLine,
  viewPreviewSql,
} from "@/features/views/view-helpers";
import type { PeerStatus, Scope, ViewInfo } from "@/lib/control";
import { copyText } from "@/lib/native";
import { formatDataType } from "@/lib/sql";
import { useStore } from "@/lib/store";
import { count } from "@/lib/text";
import { cn } from "cn";

type DetailMode = "explore" | "create" | "edit";

export function ViewsScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { generation, peer } = status.data;
  const scope = { generation, networkId: peer.networkId };
  return <ViewsWorkspace scope={scope} peer={peer} />;
}

export function ViewsWorkspace({ scope, peer }: { scope: Scope; peer?: PeerStatus }) {
  const tabs = useOptionalTabs();
  const openQuery = useOpenQuery("/views", scope);
  const queryClient = useQueryClient();
  const knownPeer = useKnownPeers(queryClient);
  const viewsQuery = useViews(scope);
  const deleteView = useDeleteView(scope);
  const requestedView = useStore(selectedViewName);

  const views = [...(viewsQuery.data ?? [])].sort((a, b) => a.name.localeCompare(b.name));
  const [filter, setFilter] = useState("");
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [mode, setMode] = useState<DetailMode>("explore");
  const [copiedSql, setCopiedSql] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [cascadePrompt, setCascadePrompt] = useState<{ name: string; dependents: string[]; message: string } | null>(
    null,
  );

  useEffect(() => {
    if (!requestedView) return;
    setSelectedName(stripViewSchema(requestedView));
    setMode("explore");
    setDeleteError(null);
    setCascadePrompt(null);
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

  function authorLabel(author: string): string {
    if (!author) return "Unknown";
    if (peer) {
      const profileName = knownPeer({ ...scope, fleetId: peer.fleetId, peerId: author })?.data?.profile.name;
      if (profileName) return profileName;
    }
    return author.length > 12 ? author.slice(0, 12) : author;
  }

  function selectView(name: string) {
    setSelectedName(stripViewSchema(name));
    setMode("explore");
    setDeleteError(null);
    setCascadePrompt(null);
  }

  function startCreate() {
    setMode("create");
    setDeleteError(null);
    setCascadePrompt(null);
  }

  function startEdit() {
    if (!selectedView) return;
    setMode("edit");
    setDeleteError(null);
    setCascadePrompt(null);
  }

  async function requestDelete(view: ViewInfo) {
    setDeleteError(null);
    setCascadePrompt(null);
    try {
      await deleteView.mutateAsync({ name: view.name, cascade: false });
      setSelectedName(null);
      setMode("explore");
    } catch (caught: unknown) {
      const message = caught instanceof Error ? caught.message : String(caught);
      const fromError = extractDependentViews(message);
      const fromView = view.used_by.map(stripViewSchema);
      const dependents = [...new Set([...fromError, ...fromView])];
      if (dependents.length > 0 || /depend/i.test(message)) {
        setCascadePrompt({ name: view.name, dependents, message });
      } else {
        setDeleteError(message);
      }
    }
  }

  async function confirmCascadeDelete(name: string) {
    setDeleteError(null);
    try {
      await deleteView.mutateAsync({ name, cascade: true });
      setCascadePrompt(null);
      setSelectedName(null);
      setMode("explore");
    } catch (caught: unknown) {
      setDeleteError(caught instanceof Error ? caught.message : String(caught));
    }
  }

  return (
    <Screen
      title="Views"
      subtitle="Plain SQL views — run live over the corpus, store no extra rows"
      actions={
        <>
          <RefreshButton busy={viewsQuery.isFetching} onClick={() => void viewsQuery.refetch()} />
          <Button size="sm" onClick={startCreate}>
            <Plus />
            New view
          </Button>
        </>
      }
    >
      <div className="flex min-h-0 flex-1">
        <aside
          aria-label="Fleet views"
          className="flex w-72 shrink-0 flex-col border-r bg-panel/40"
        >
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

          <div className="min-h-0 flex-1 overflow-auto p-1.5">
            {viewsQuery.isPending ? (
              <p className="px-2 py-4 text-center text-xs text-muted-foreground">Loading views…</p>
            ) : filteredViews.length === 0 ? (
              <div className="space-y-2 px-3 py-6 text-center text-xs text-muted-foreground">
                <p>
                  {views.length === 0
                    ? "No views saved yet. Plain SQL views run live over the corpus and store no extra rows."
                    : "No views match this filter."}
                </p>
                {views.length === 0 && (
                  <Button size="xs" variant="outline" onClick={startCreate}>
                    <Plus />
                    New view
                  </Button>
                )}
              </div>
            ) : (
              <ul className="space-y-0.5">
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
                          "flex w-full flex-col gap-1 rounded-md px-2.5 py-2 text-left transition-colors",
                          isSelected
                            ? "bg-selected text-foreground"
                            : "text-foreground/90 hover:bg-foreground/5",
                        )}
                      >
                        <div className="flex items-center gap-1.5">
                          <Layers className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                          <span className="min-w-0 flex-1 truncate font-mono text-xs font-medium">
                            views.{view.name}
                          </span>
                          {view.error && (
                            <span
                              title={view.error}
                              className="inline-flex shrink-0 items-center gap-1 rounded bg-destructive/15 px-1.5 py-0.5 text-[10px] font-medium text-destructive-foreground"
                            >
                              <AlertTriangle className="size-2.5" aria-hidden="true" />
                              Broken
                            </span>
                          )}
                        </div>
                        <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                          <span className="min-w-0 flex-1 truncate">{summary || "No description"}</span>
                          <span className="shrink-0 tabular-nums">{count(view.columns.length, "column")}</span>
                        </div>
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
            <div className="mx-auto w-full max-w-3xl space-y-4 p-5">
              <div>
                <h2 className="text-sm font-semibold">New view</h2>
                <p className="text-xs text-muted-foreground">
                  Plain SQL view — runs live over the corpus, stores no extra rows.
                </p>
              </div>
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
          ) : mode === "edit" && selectedView ? (
            <div className="mx-auto w-full max-w-3xl space-y-4 p-5">
              <div>
                <h2 className="font-mono text-sm font-semibold">Edit views.{selectedView.name}</h2>
                <p className="text-xs text-muted-foreground">
                  Plain SQL view — runs live over the corpus, stores no extra rows.
                </p>
              </div>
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
                onSaved={(saved) => {
                  setSelectedName(saved.name);
                  setMode("explore");
                }}
                onCancel={() => setMode("explore")}
              />
            </div>
          ) : selectedView ? (
            <div className="mx-auto w-full max-w-3xl space-y-5 p-5">
              <div className="flex flex-wrap items-start justify-between gap-3 border-b pb-4">
                <div className="min-w-0 space-y-1">
                  <h2 className="font-mono text-base font-semibold text-foreground select-text">
                    views.{selectedView.name}
                  </h2>
                  <p className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
                    <span>Plain SQL view</span>
                    <span aria-hidden="true">·</span>
                    <span>Author: {authorLabel(selectedView.author)}</span>
                    {selectedView.updated_at > 0 && (
                      <>
                        <span aria-hidden="true">·</span>
                        <span>
                          Updated <Timestamp value={new Date(selectedView.updated_at).toISOString()} short />
                        </span>
                      </>
                    )}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <Button
                    type="button"
                    size="sm"
                    onClick={() => openQuery(viewPreviewSql(selectedView.name))}
                  >
                    <SquareTerminal />
                    Open in SQL
                  </Button>
                  {tabs && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() =>
                        tabs.openAgentTab({
                          contexts: [buildViewAgentContext(selectedView)],
                        })
                      }
                    >
                      <AgentIcon />
                      Ask Agent
                    </Button>
                  )}
                  <Button type="button" variant="outline" size="sm" onClick={startEdit}>
                    <Pencil />
                    Edit
                  </Button>
                  <Button
                    type="button"
                    variant="destructive-outline"
                    size="sm"
                    disabled={deleteView.isPending}
                    onClick={() => void requestDelete(selectedView)}
                  >
                    <Trash2 />
                    {deleteView.isPending ? "Deleting…" : "Delete"}
                  </Button>
                </div>
              </div>

              {selectedView.error && (
                <div
                  role="alert"
                  className="flex items-start gap-2.5 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive-foreground"
                >
                  <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                  <div className="min-w-0 space-y-0.5">
                    <p className="font-medium">Broken view dependency</p>
                    <p className="font-mono wrap-anywhere whitespace-pre-wrap select-text">{selectedView.error}</p>
                  </div>
                </div>
              )}

              {cascadePrompt && cascadePrompt.name === selectedView.name && (
                <div
                  role="alert"
                  className="space-y-2.5 rounded-lg border border-destructive/45 bg-destructive/10 px-3.5 py-3 text-xs"
                >
                  <p className="font-medium text-destructive-foreground">
                    Other views depend on views.{cascadePrompt.name}
                  </p>
                  {cascadePrompt.dependents.length > 0 ? (
                    <p className="text-foreground">
                      Deleting with cascade will also delete:{" "}
                      <span className="font-mono">
                        {cascadePrompt.dependents.map((dep) => `views.${dep}`).join(", ")}
                      </span>
                      .
                    </p>
                  ) : (
                    <p className="font-mono text-destructive-foreground wrap-anywhere">{cascadePrompt.message}</p>
                  )}
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      variant="destructive"
                      size="xs"
                      disabled={deleteView.isPending}
                      onClick={() => void confirmCascadeDelete(cascadePrompt.name)}
                    >
                      {deleteView.isPending ? "Deleting…" : "Delete with dependents"}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      disabled={deleteView.isPending}
                      onClick={() => setCascadePrompt(null)}
                    >
                      Cancel
                    </Button>
                  </div>
                </div>
              )}

              {deleteError && (
                <p role="alert" className="rounded-lg border border-destructive/40 bg-destructive/8 px-3 py-2 text-xs text-destructive-foreground select-text">
                  Could not delete view: {deleteError}
                </p>
              )}

              <section className="space-y-2">
                <h3 className="text-[11px] font-medium text-muted-foreground">Description</h3>
                {selectedView.description.trim() ? (
                  <AssistantMarkdown
                    text={selectedView.description}
                    onOpenUrl={(url) => tabs?.openBrowseTab(url)}
                    onOpenSql={(snippet) => openQuery(snippet)}
                  />
                ) : (
                  <p className="text-xs text-muted-foreground">No description yet.</p>
                )}
              </section>

              <section className="space-y-2">
                <h3 className="text-[11px] font-medium text-muted-foreground">
                  Schema ({count(selectedView.columns.length, "column")})
                </h3>
                {selectedView.columns.length > 0 ? (
                  <div className="overflow-hidden rounded-lg border">
                    <table className="w-full border-collapse text-xs">
                      <thead>
                        <tr className="border-b bg-panel text-left text-[11px] font-medium text-muted-foreground">
                          <th className="px-3 py-1.5">Column</th>
                          <th className="px-3 py-1.5">Type</th>
                          <th className="px-3 py-1.5">Description</th>
                        </tr>
                      </thead>
                      <tbody>
                        {selectedView.columns.map((column) => (
                          <tr key={column.name} className="border-b last:border-b-0">
                            <td className="px-3 py-1.5 font-mono text-foreground select-text">{column.name}</td>
                            <td className="px-3 py-1.5 text-muted-foreground" title={column.data_type}>
                              {formatDataType(column.data_type)}
                            </td>
                            <td className="px-3 py-1.5 text-foreground/90">
                              {column.description || <span className="text-muted-foreground">—</span>}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <p className="text-xs text-muted-foreground">No inferred columns available.</p>
                )}
              </section>

              {(selectedView.uses.length > 0 || selectedView.used_by.length > 0) && (
                <section className="space-y-2">
                  <h3 className="text-[11px] font-medium text-muted-foreground">Dependencies</h3>
                  <div className="space-y-2 rounded-lg border bg-panel/50 p-3 text-xs">
                    {selectedView.uses.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-muted-foreground">Uses</span>
                        {selectedView.uses.map((dep) => {
                          const target = stripViewSchema(dep);
                          return (
                            <Button
                              key={target}
                              type="button"
                              size="xs"
                              variant="outline"
                              onClick={() => selectView(target)}
                              className="font-mono"
                            >
                              views.{target}
                            </Button>
                          );
                        })}
                      </div>
                    )}
                    {selectedView.used_by.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-muted-foreground">Used by</span>
                        {selectedView.used_by.map((dep) => {
                          const target = stripViewSchema(dep);
                          return (
                            <Button
                              key={target}
                              type="button"
                              size="xs"
                              variant="outline"
                              onClick={() => selectView(target)}
                              className="font-mono"
                            >
                              views.{target}
                            </Button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </section>
              )}

              <section className="space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-[11px] font-medium text-muted-foreground">SQL definition</h3>
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onClick={() => {
                      copyText(selectedView.sql);
                      setCopiedSql(true);
                    }}
                  >
                    {copiedSql ? <Check className="size-3" /> : <Copy className="size-3" />}
                    {copiedSql ? "Copied" : "Copy"}
                  </Button>
                </div>
                <pre className="overflow-x-auto rounded-lg border bg-panel px-3.5 py-3 font-mono text-xs leading-relaxed text-foreground select-text">
                  <code>{selectedView.sql}</code>
                </pre>
              </section>
            </div>
          ) : (
            <EmptyState>
              {viewsQuery.isPending
                ? "Loading views…"
                : "Select a view to inspect its description, columns and SQL definition, or create a new view."}
            </EmptyState>
          )}
        </section>
      </div>
    </Screen>
  );
}
