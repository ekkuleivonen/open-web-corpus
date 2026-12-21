import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowDownLeft, ArrowUpRight, Loader2 } from "lucide-react";
import { useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { control, type OmniboxHit, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";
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
  const targetKey = `${scope.generation}:${scope.networkId}:${hit.site}:${hit.url}:${capture.id}`;
  const [selection, setSelection] = useState<{ key: string; groupId: string | null }>({
    key: targetKey,
    groupId: null,
  });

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

  const coverageParts: string[] = [];
  for (const reply of [incomingQuery.data, outgoingQuery.data, capturedSitesQuery.data]) {
    const text = reply?.coverage?.trim();
    if (text && !coverageParts.includes(text)) coverageParts.push(text);
  }
  const coverageText = coverageParts.join(" · ");

  const indexingUncertain = Boolean(
    incomingQuery.data?.indexingUncertain ||
      outgoingQuery.data?.indexingUncertain ||
      capturedSitesQuery.data?.indexingUncertain,
  );

  const hasAnyError = incomingQuery.isError || (capture.hasBody && outgoingQuery.isError) || capturedSitesQuery.isError;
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

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5 rounded-[var(--control-radius)] border bg-panel px-3.5 py-2 text-xs">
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

        {coverageText && !indexingUncertain && !hasAnyError && (
          <span className="text-[11px] text-muted-foreground">{coverageText}</span>
        )}
      </div>

      {indexingUncertain && (
        <p
          role="status"
          className="flex items-center gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground"
        >
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="wrap-anywhere">
            {coverageText || "Indexing is still catching up. Check indexing before ruling out links."}
          </span>
        </p>
      )}

      {incomingQuery.isError && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--control-radius)] border border-destructive/40 bg-panel px-3.5 py-2.5 text-xs"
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
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--control-radius)] border border-destructive/40 bg-panel px-3.5 py-2.5 text-xs"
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
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3.5 py-2 text-xs text-warning-foreground"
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
        <div role="status" className="flex items-center gap-2 py-6 text-xs text-muted-foreground">
          <Loader2 className="size-4 animate-spin" aria-hidden="true" />
          <span>Loading links…</span>
        </div>
      ) : bothFailed ? null : displayedGroups.length === 0 && !incomingPending && !outgoingPending ? (
        <div className="rounded-[var(--control-radius)] border bg-panel p-6 text-xs text-muted-foreground">
          {indexingUncertain
            ? "No links indexed yet. Check indexing before ruling out links for this page."
            : incomingQuery.isError || (capture.hasBody && outgoingQuery.isError)
              ? "No links available from the queries that succeeded."
              : "No incoming or outgoing links indexed for this page."}
        </div>
      ) : (
        <>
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
                : "Click a site orb to inspect its links"
            }
          />

          {overflowNotes.length > 0 && (
            <p className="text-[11px] text-muted-foreground">{overflowNotes.join(" · ")}</p>
          )}

          {selectedGroup && (
            <section
              aria-label={`Links for ${selectedGroup.site}`}
              className="flex max-h-64 flex-col overflow-hidden rounded-[var(--control-radius)] border bg-panel"
            >
              <div className="flex flex-wrap items-center justify-between gap-2 border-b px-3.5 py-2 text-xs">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                  <strong className="font-semibold text-foreground">{selectedGroup.site}</strong>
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
                <button
                  type="button"
                  onClick={() => setSelection({ key: targetKey, groupId: null })}
                  className="text-[11px] text-muted-foreground hover:text-foreground"
                >
                  Clear
                </button>
              </div>
              <ul className="divide-y overflow-auto">
                {selectedGroup.links.map((entry) => (
                  <li key={`${entry.url}\0${entry.anchorText ?? ""}`}>
                    <button
                      type="button"
                      onClick={() => onOpenUrl(entry.url)}
                      className="flex w-full items-baseline justify-between gap-3 px-3.5 py-2 text-left text-xs transition-colors hover:bg-accent/60 focus-visible:bg-accent/60"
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
        </>
      )}
    </div>
  );
}
