import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowDownLeft, ArrowUpRight, Download, SquareTerminal, X } from "lucide-react";
import { useMemo, useState } from "react";
import { useOpenQuery } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { control, type OmniboxHit, type Scope } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { formatSqlCoverage } from "./history";
import { LinksGraph } from "./links-graph";
import {
  LINKS_LIMIT,
  LINKS_ORB_LIMIT,
  type SiteLinkGroup,
  type TimelineCapture,
  capturedSitesSql,
  groupLinks,
  incomingLinksSql,
  outgoingLinksSql,
  parseCapturedSites,
} from "./sql";

export function outgoingLinksQueryOptions(scope: Scope, site: string, captureId: string, refreshTick: number) {
  const sql = outgoingLinksSql(site, captureId);
  return queryOptions({
    queryKey: ["browse", "links", "outgoing", scope.generation, scope.networkId, site, captureId, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export function incomingLinksQueryOptions(scope: Scope, url: string, refreshTick: number) {
  const sql = incomingLinksSql(url);
  return queryOptions({
    queryKey: ["browse", "links", "incoming", scope.generation, scope.networkId, url, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export function capturedSitesQueryOptions(scope: Scope, refreshTick: number) {
  const sql = capturedSitesSql();
  return queryOptions({
    queryKey: ["browse", "links", "captured-sites", scope.generation, scope.networkId, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export type LinksViewProps = {
  scope: Scope;
  hit: OmniboxHit;
  capture: TimelineCapture;
  onOpenUrl: (url: string) => void;
  refreshTick?: number;
};

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function captureStatusBadge(group: SiteLinkGroup, checking: boolean) {
  if (group.captured === true) {
    return (
      <span className="rounded-full border border-success/40 bg-success/10 px-2 py-0.5 text-[11px] font-medium text-success-foreground">
        captured
      </span>
    );
  }
  if (group.captured === false) {
    return (
      <span className="rounded-full border border-dashed border-muted-foreground/60 px-2 py-0.5 text-[11px] font-medium text-muted-foreground">
        uncaptured
      </span>
    );
  }
  return (
    <span className="rounded-full border border-border px-2 py-0.5 text-[11px] font-medium text-muted-foreground">
      {checking ? "checking…" : "status unknown"}
    </span>
  );
}

export function LinksView({ scope, hit, capture, onOpenUrl, refreshTick = 0 }: LinksViewProps) {
  const research = useOptionalResearch();
  const openQuery = useOpenQuery("/browse", scope);
  const targetKey = `${scope.generation}:${scope.networkId}:${hit.site}:${hit.url}:${capture.id}`;
  const [selection, setSelection] = useState<{ key: string; groupId: string | null }>({
    key: targetKey,
    groupId: null,
  });
  const [viewMode, setViewMode] = useState<"graph" | "table">("graph");
  const [filterState, setFilterState] = useState<{ key: string; text: string }>({ key: targetKey, text: "" });
  const tableFilter = filterState.key === targetKey ? filterState.text : "";

  function openLink(url: string, event?: { metaKey?: boolean; ctrlKey?: boolean }) {
    if (research && (event?.metaKey || event?.ctrlKey)) {
      research.openBrowse(url, { newResearch: true });
      return;
    }
    onOpenUrl(url);
  }

  const outgoingQuery = useQuery({
    ...outgoingLinksQueryOptions(scope, hit.site, capture.id, refreshTick),
    enabled: capture.hasBody,
  });

  const incomingQuery = useQuery(incomingLinksQueryOptions(scope, hit.url, refreshTick));

  const outgoingRawRows = capture.hasBody && outgoingQuery.isSuccess ? outgoingQuery.data.rows : [];
  const outgoingCapped = outgoingRawRows.length > LINKS_LIMIT;
  const outgoingRows = useMemo(
    () => (outgoingCapped ? outgoingRawRows.slice(0, LINKS_LIMIT) : outgoingRawRows),
    [outgoingCapped, outgoingRawRows],
  );

  const incomingRawRows = incomingQuery.isSuccess ? incomingQuery.data.rows : [];
  const incomingCapped = incomingRawRows.length > LINKS_LIMIT;
  const incomingRows = useMemo(
    () => (incomingCapped ? incomingRawRows.slice(0, LINKS_LIMIT) : incomingRawRows),
    [incomingCapped, incomingRawRows],
  );

  const capturedSitesQuery = useQuery({
    ...capturedSitesQueryOptions(scope, refreshTick),
    enabled: outgoingRows.length > 0,
  });

  const capturedSites = useMemo(
    () => (capturedSitesQuery.isSuccess ? parseCapturedSites(capturedSitesQuery.data.rows) : null),
    [capturedSitesQuery.isSuccess, capturedSitesQuery.data],
  );

  const incoming = useMemo(() => groupLinks(incomingRows, "incoming", null), [incomingRows]);
  const outgoing = useMemo(() => groupLinks(outgoingRows, "outgoing", capturedSites), [outgoingRows, capturedSites]);

  const displayedGroups = useMemo(
    () => [...incoming.displayed, ...outgoing.displayed],
    [incoming.displayed, outgoing.displayed],
  );

  const activeSelectedId = selection.key === targetKey ? selection.groupId : null;
  const selectedGroup = activeSelectedId
    ? displayedGroups.find((group) => group.id === activeSelectedId) ?? null
    : null;

  const outgoingPending = capture.hasBody && outgoingQuery.isPending;
  const incomingPending = incomingQuery.isPending;
  const initialLoading =
    (outgoingPending && incomingPending) ||
    (!capture.hasBody && incomingPending);

  const coverage = formatSqlCoverage([
    incomingQuery.data,
    outgoingQuery.data,
    capturedSitesQuery.data,
  ]);
  const indexingUncertain = Boolean(coverage?.uncertain);

  const bothFailed = incomingQuery.isError && (!capture.hasBody || outgoingQuery.isError);

  const overflowNotes: string[] = [];
  if (incoming.overflowCount > 0) {
    overflowNotes.push(
      `Showing top ${formatNumber(LINKS_ORB_LIMIT)} incoming sites (${formatNumber(incoming.overflowCount)} more not shown)`,
    );
  }
  if (outgoing.overflowCount > 0) {
    overflowNotes.push(
      `Showing top ${formatNumber(LINKS_ORB_LIMIT)} outgoing sites (${formatNumber(outgoing.overflowCount)} more not shown)`,
    );
  }
  if (incomingCapped) {
    overflowNotes.push(`Incoming links capped at ${formatNumber(LINKS_LIMIT)}`);
  }
  if (outgoingCapped) {
    overflowNotes.push(`Outgoing links capped at ${formatNumber(LINKS_LIMIT)}`);
  }

  const unfilteredTableEntries = useMemo(
    () =>
      [...incoming.groups, ...outgoing.groups].flatMap((group) =>
        group.links.map((entry) => ({
          direction: group.direction,
          site: group.site,
          captured: group.captured,
          url: entry.url,
          anchorText: entry.anchorText ?? "",
          count: entry.count,
        })),
      ),
    [incoming.groups, outgoing.groups],
  );

  const allTableEntries = useMemo(() => {
    const q = tableFilter.trim().toLowerCase();
    if (!q) return unfilteredTableEntries;
    return unfilteredTableEntries.filter(
      (item) =>
        item.site.toLowerCase().includes(q) ||
        item.url.toLowerCase().includes(q) ||
        item.anchorText.toLowerCase().includes(q) ||
        item.direction.includes(q),
    );
  }, [unfilteredTableEntries, tableFilter]);

  const exportEntries = viewMode === "table" ? allTableEntries : unfilteredTableEntries;
  const openLinksSql =
    selectedGroup?.direction === "incoming" || !capture.hasBody
      ? incomingLinksSql(hit.url)
      : outgoingLinksSql(hit.site, capture.id);

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b px-4 py-2 text-xs">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="inline-flex items-center gap-1 font-medium text-foreground">
            <ArrowDownLeft className="size-3.5 text-muted-foreground" aria-hidden="true" />
            {incomingQuery.isError
              ? "Incoming links unavailable"
              : incomingPending
                ? "Loading incoming links…"
                : `${count(incoming.totalLinks, "incoming link")} across ${count(incoming.groups.length, "site")}`}
          </span>
          <span className="text-muted-foreground" aria-hidden="true">
            ·
          </span>
          <span className="inline-flex items-center gap-1 font-medium text-foreground">
            <ArrowUpRight className="size-3.5 text-muted-foreground" aria-hidden="true" />
            {!capture.hasBody
              ? "0 outgoing links (no kept body)"
              : outgoingQuery.isError
                ? "Outgoing links unavailable"
                : outgoingPending
                  ? "Loading outgoing links…"
                  : `${count(outgoing.totalLinks, "outgoing link")} across ${count(outgoing.groups.length, "site")}`}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <div role="group" aria-label="Links view" className="inline-flex rounded-md border bg-accent p-0.5">
            <Button
              type="button"
              size="xs"
              variant="segment"
              aria-pressed={viewMode === "graph"}
              onClick={() => setViewMode("graph")}
              className="h-5"
            >
              Graph
            </Button>
            <Button
              type="button"
              size="xs"
              variant="segment"
              aria-pressed={viewMode === "table"}
              onClick={() => setViewMode("table")}
              className="h-5"
            >
              Table
            </Button>
          </div>
          {exportEntries.length > 0 && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              onClick={() =>
                void exportCsv(
                  `owc-links-${hit.site}.csv`,
                  toCsv(
                    ["direction", "site", "url", "anchor_text", "count"],
                    exportEntries.map((item) => [item.direction, item.site, item.url, item.anchorText, item.count]),
                  ),
                )
              }
            >
              <Download />
              Export {exportEntries.length}
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="outline"
            onClick={() => openQuery(openLinksSql)}
          >
            <SquareTerminal />
            Open in SQL
          </Button>
        </div>
      </div>

      {indexingUncertain && (
        <p
          role="status"
          className="flex shrink-0 items-center gap-1.5 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
        >
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="wrap-anywhere">
            {coverage?.text || "Indexing is still catching up. Check indexing before ruling out links."}
          </span>
        </p>
      )}

      {incomingQuery.isError && (
        <div
          role="alert"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-panel px-4 py-2 text-xs"
        >
          <div className="min-w-0 space-y-0.5">
            <p className="font-medium text-destructive-foreground">Could not load incoming links</p>
            <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(incomingQuery.error)}</p>
          </div>
          <Button type="button" size="xs" variant="outline" onClick={() => void incomingQuery.refetch()}>
            Try again
          </Button>
        </div>
      )}

      {capture.hasBody && outgoingQuery.isError && (
        <div
          role="alert"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-panel px-4 py-2 text-xs"
        >
          <div className="min-w-0 space-y-0.5">
            <p className="font-medium text-destructive-foreground">Could not load outgoing links</p>
            <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(outgoingQuery.error)}</p>
          </div>
          <Button type="button" size="xs" variant="outline" onClick={() => void outgoingQuery.refetch()}>
            Try again
          </Button>
        </div>
      )}

      {capturedSitesQuery.isError && (
        <div
          role="alert"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
        >
          <div className="flex min-w-0 items-start gap-1.5">
            <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">
              Could not check which outgoing sites are captured: {errorText(capturedSitesQuery.error)}
            </span>
          </div>
          <Button type="button" size="xs" variant="outline" onClick={() => void capturedSitesQuery.refetch()}>
            Try again
          </Button>
        </div>
      )}

      {initialLoading ? (
        <div role="status" className="flex items-center gap-2 p-6 text-xs text-muted-foreground">
          <LoadingTiles />
          <span>Loading links…</span>
        </div>
      ) : bothFailed ? null : displayedGroups.length === 0 && !incomingPending && !outgoingPending ? (
        <div className="p-6 text-xs text-muted-foreground">
          {indexingUncertain
            ? "No links indexed yet. Check indexing before ruling out links for this page."
            : incomingQuery.isError || (capture.hasBody && outgoingQuery.isError)
              ? "No links available from the queries that succeeded."
              : "No incoming or outgoing links indexed for this page."}
        </div>
      ) : viewMode === "table" ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="flex shrink-0 items-center justify-between gap-2 border-b bg-panel px-4 py-1.5">
            <Input
              type="search"
              aria-label="Filter links"
              placeholder="Filter by site, URL or anchor text…"
              value={tableFilter}
              onChange={(event) => setFilterState({ key: targetKey, text: event.target.value })}
              className="h-7 max-w-sm text-xs"
            />
            <span className="text-[11px] text-muted-foreground tabular-nums">
              {count(allTableEntries.length, "link")}
            </span>
          </div>
          <div className="min-h-0 flex-1 overflow-auto">
            <table className="w-full text-left text-xs">
              <thead className="sticky top-0 z-10 border-b bg-panel text-[11px] text-muted-foreground">
                <tr>
                  <th className="px-4 py-1.5 font-medium">Direction</th>
                  <th className="px-3 py-1.5 font-medium">Site</th>
                  <th className="px-3 py-1.5 font-medium">URL</th>
                  <th className="px-3 py-1.5 font-medium">Anchor</th>
                  <th className="px-4 py-1.5 text-right font-medium">Count</th>
                </tr>
              </thead>
              <tbody className="divide-y">
                {allTableEntries.map((item) => (
                  <tr key={`${item.direction}\0${item.url}\0${item.anchorText}`} className="hover:bg-accent/50">
                    <td className="px-4 py-1.5 whitespace-nowrap capitalize text-muted-foreground">{item.direction}</td>
                    <td className="px-3 py-1.5 whitespace-nowrap font-mono">{item.site}</td>
                    <td className="px-3 py-1.5">
                      <button
                        type="button"
                        onClick={(event) => openLink(item.url, event)}
                        className="text-left font-mono text-foreground wrap-anywhere hover:text-primary hover:underline"
                      >
                        {item.url}
                      </button>
                    </td>
                    <td className="px-3 py-1.5 text-muted-foreground wrap-anywhere">{item.anchorText || "—"}</td>
                    <td className="px-4 py-1.5 text-right font-mono tabular-nums">{formatNumber(item.count)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {(incomingCapped || outgoingCapped) && (
            <p className="shrink-0 border-t bg-panel px-4 py-1 text-[11px] text-muted-foreground">
              {[
                incomingCapped ? `Incoming links capped at ${formatNumber(LINKS_LIMIT)}` : null,
                outgoingCapped ? `Outgoing links capped at ${formatNumber(LINKS_LIMIT)}` : null,
              ]
                .filter(Boolean)
                .join(" · ")}
            </p>
          )}
        </div>
      ) : (
        <div className="@container flex min-h-0 flex-1 overflow-hidden">
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden @[820px]:flex-row">
            <div className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
              <LinksGraph
                pageUrl={hit.url}
                pageSite={hit.site}
                incoming={incoming.displayed}
                outgoing={outgoing.displayed}
                selectedId={selectedGroup?.id ?? null}
                onSelect={(groupId) => setSelection({ key: targetKey, groupId })}
                hint={
                  incomingPending || outgoingPending
                    ? "Loading remaining links…"
                    : "Select a site to inspect its links."
                }
              />
              {overflowNotes.length > 0 && (
                <p className="shrink-0 border-t bg-panel px-4 py-1 text-[11px] text-muted-foreground">
                  {overflowNotes.join(" · ")}
                </p>
              )}
            </div>

            {selectedGroup && (
              <section
                aria-label={`Links for ${selectedGroup.site}`}
                className="flex max-h-[45%] shrink-0 flex-col overflow-hidden border-t bg-background @[820px]:max-h-none @[820px]:w-80 @[820px]:border-t-0 @[820px]:border-l"
              >
                <div className="flex shrink-0 items-center justify-between gap-2 border-b bg-panel px-4 py-2 text-xs">
                  <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                    <strong className="truncate font-semibold text-foreground">{selectedGroup.site}</strong>
                    <span className="text-muted-foreground" aria-hidden="true">
                      ·
                    </span>
                    <span className="text-muted-foreground">
                      {count(
                        selectedGroup.count,
                        selectedGroup.direction === "incoming" ? "incoming link" : "outgoing link",
                      )}
                    </span>
                    {captureStatusBadge(selectedGroup, capturedSitesQuery.isPending)}
                  </div>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    aria-label="Clear selection"
                    title="Clear selection"
                    onClick={() => setSelection({ key: targetKey, groupId: null })}
                  >
                    <X />
                  </Button>
                </div>
                <ul className="min-h-0 flex-1 divide-y overflow-auto">
                  {selectedGroup.links.map((entry) => (
                    <li key={`${entry.url}\0${entry.anchorText ?? ""}`}>
                      <button
                        type="button"
                        onClick={(event) => openLink(entry.url, event)}
                        className="flex w-full items-baseline justify-between gap-3 px-4 py-2 text-left text-xs transition-colors hover:bg-accent/60 focus-visible:bg-accent/60"
                      >
                        <span className="min-w-0 flex-1 space-y-0.5">
                          <span className="block font-mono text-foreground wrap-anywhere">{entry.url}</span>
                          {entry.anchorText && (
                            <span className="block text-muted-foreground wrap-anywhere">“{entry.anchorText}”</span>
                          )}
                        </span>
                        {entry.count > 1 && (
                          <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
                            ×{formatNumber(entry.count)}
                          </span>
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
