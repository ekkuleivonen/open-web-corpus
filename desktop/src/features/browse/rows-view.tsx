import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, Loader2, SquareTerminal, X } from "lucide-react";
import { useMemo, useState } from "react";
import { useOpenQuery } from "@/app/session";
import { type Column, DataTable } from "@/components/data-table";
import { Button } from "@/components/ui/button";
import { control, type OmniboxHit, type Scope, type Value } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import {
  ROWS_PAGE_SIZE,
  type RowsTable,
  type TimelineCapture,
  csvRowsSql,
  domRowsSql,
  jsonRowsSql,
  parseDocumentContent,
  parseRowCount,
  rowCountSql,
  rowsDraftSql,
  rowsTableForFormat,
} from "./sql";

type IndexedRow = {
  index: number;
  values: Value[];
};

const TABLE_COLUMNS: Record<RowsTable, readonly { name: string; align?: "right"; fill?: boolean; className?: string }[]> = {
  dom: [
    { name: "node_index", align: "right", className: "font-mono" },
    { name: "depth", align: "right", className: "font-mono" },
    { name: "kind", className: "font-mono" },
    { name: "name", className: "font-mono" },
    { name: "attributes", className: "font-mono max-w-[36ch]" },
    { name: "text", fill: true, className: "font-mono" },
  ],
  json: [
    { name: "value_index", align: "right", className: "font-mono" },
    { name: "parent_index", align: "right", className: "font-mono" },
    { name: "path", className: "font-mono max-w-[36ch]" },
    { name: "array_indices", className: "font-mono" },
    { name: "kind", className: "font-mono" },
    { name: "raw", fill: true, className: "font-mono" },
  ],
  csv: [
    { name: "row_index", align: "right", className: "font-mono" },
    { name: "cells", className: "font-mono max-w-[44ch]" },
    { name: "raw", fill: true, className: "font-mono" },
  ],
};

function rowsSqlForTable(site: string, captureId: string, table: RowsTable, offset: number): string {
  if (table === "dom") return domRowsSql(site, captureId, offset, ROWS_PAGE_SIZE);
  if (table === "json") return jsonRowsSql(site, captureId, offset, ROWS_PAGE_SIZE);
  return csvRowsSql(site, captureId, offset, ROWS_PAGE_SIZE);
}

export function rowCountQueryOptions(
  scope: Scope,
  site: string,
  captureId: string,
  table: RowsTable,
  refreshTick: number,
) {
  const sql = rowCountSql(site, captureId, table);
  return queryOptions({
    queryKey: ["browse", "rows", "count", scope.generation, scope.networkId, site, captureId, table, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export function tableRowsQueryOptions(
  scope: Scope,
  site: string,
  captureId: string,
  table: RowsTable,
  offset: number,
  refreshTick: number,
) {
  const sql = rowsSqlForTable(site, captureId, table, offset);
  return queryOptions({
    queryKey: ["browse", "rows", "page", scope.generation, scope.networkId, site, captureId, table, offset, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function Cell({ value }: { value: Value | undefined }) {
  if (value === null || value === undefined) {
    return <span className="text-muted-foreground">null</span>;
  }
  if (typeof value === "number") return formatNumber(value);
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}

function noBodyReason(capture: TimelineCapture): string {
  if (capture.redirectUrl) {
    return "This capture was a redirect and kept no response body, so no indexed rows exist.";
  }
  if (capture.httpStatus === null) {
    return "This fetch failed with no response body, so no indexed rows exist.";
  }
  if (capture.flagged) {
    return "This flagged capture kept no response body, so no indexed rows exist.";
  }
  return "No response body was kept for this capture, so no indexed rows exist.";
}

export type RowsViewProps = {
  scope: Scope;
  hit: OmniboxHit;
  capture: TimelineCapture;
  refreshTick?: number;
};

export function RowsView({ scope, hit, capture, refreshTick = 0 }: RowsViewProps) {
  const openQuery = useOpenQuery("/browse", scope);
  const baseTable = rowsTableForFormat(capture.format);
  const supportsEmbeddedJson = capture.format === "html" || capture.format === "xml";
  const targetKey = `${scope.generation}:${scope.networkId}:${hit.site}:${hit.url}:${capture.id}`;

  const [viewState, setViewState] = useState<{
    key: string;
    table: RowsTable;
    offset: number;
    selectedIndex: number | null;
  }>({
    key: targetKey,
    table: baseTable ?? "dom",
    offset: 0,
    selectedIndex: null,
  });

  const activeTable: RowsTable =
    baseTable === null
      ? "dom"
      : viewState.key === targetKey && (viewState.table === baseTable || (supportsEmbeddedJson && viewState.table === "json"))
        ? viewState.table
        : baseTable;
  const offset = viewState.key === targetKey ? viewState.offset : 0;
  const selectedIndex = viewState.key === targetKey ? viewState.selectedIndex : null;

  const docQuery = useQuery({
    ...documentContentQueryOptions(scope, hit.site, capture.id, refreshTick),
    enabled: capture.hasBody && baseTable !== null,
  });

  const doc = docQuery.isSuccess ? parseDocumentContent(docQuery.data.rows) : null;
  const parseError = doc?.parseError ?? null;
  const canQueryTables = capture.hasBody && baseTable !== null && docQuery.isSuccess && parseError === null;

  const primaryCountQuery = useQuery({
    ...rowCountQueryOptions(scope, hit.site, capture.id, baseTable ?? "dom", refreshTick),
    enabled: canQueryTables,
  });

  const embeddedJsonCountQuery = useQuery({
    ...rowCountQueryOptions(scope, hit.site, capture.id, "json", refreshTick),
    enabled: canQueryTables && supportsEmbeddedJson,
  });

  const rowsQuery = useQuery({
    ...tableRowsQueryOptions(scope, hit.site, capture.id, activeTable, offset, refreshTick),
    enabled: canQueryTables,
  });

  const primaryCount = primaryCountQuery.isSuccess ? parseRowCount(primaryCountQuery.data.rows) : null;
  const embeddedJsonCount =
    supportsEmbeddedJson && embeddedJsonCountQuery.isSuccess
      ? parseRowCount(embeddedJsonCountQuery.data.rows)
      : null;

  const rawRows = rowsQuery.isSuccess ? rowsQuery.data.rows : [];
  const hasMore = rawRows.length > ROWS_PAGE_SIZE;
  const rows = useMemo<IndexedRow[]>(
    () => (hasMore ? rawRows.slice(0, ROWS_PAGE_SIZE) : rawRows).map((values, index) => ({ index: offset + index, values })),
    [hasMore, offset, rawRows],
  );

  const columnSpecs = TABLE_COLUMNS[activeTable];
  const columns = useMemo<Column<IndexedRow>[]>(
    () =>
      columnSpecs.map((spec, columnIndex) => ({
        key: `${activeTable}:${spec.name}`,
        header: spec.name,
        align: spec.align,
        fill: spec.fill,
        className: spec.className,
        cell: (row) => <Cell value={row.values[columnIndex]} />,
      })),
    [activeTable, columnSpecs],
  );

  const selectedRow = selectedIndex === null ? null : rows.find((row) => row.index === selectedIndex) ?? null;

  if (!capture.hasBody) {
    return (
      <div className="rounded-[var(--control-radius)] border bg-panel p-4 text-xs text-muted-foreground">
        {noBodyReason(capture)}
      </div>
    );
  }

  if (baseTable === null) {
    return (
      <div className="rounded-[var(--control-radius)] border bg-panel p-4 text-xs text-muted-foreground">
        Unparsed format{capture.mediaType ? ` (${capture.mediaType})` : ""} — no indexed parser rows were built for this capture. The Content tab still displays the kept text.
      </div>
    );
  }

  if (docQuery.isError) {
    return (
      <div role="alert" className="space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs">
        <p className="font-medium text-destructive-foreground">Could not check document parse status</p>
        <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(docQuery.error)}</p>
        <Button type="button" size="xs" variant="outline" onClick={() => void docQuery.refetch()}>
          Try again
        </Button>
      </div>
    );
  }

  if (docQuery.isPending) {
    return (
      <div role="status" className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
        <Loader2 className="size-4 animate-spin" aria-hidden="true" />
        <span>Loading rows…</span>
      </div>
    );
  }

  if (parseError !== null) {
    return (
      <div className="space-y-3">
        {docQuery.data.indexingUncertain && (
          <p
            role="status"
            className="flex items-center gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground"
          >
            <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">{docQuery.data.coverage}</span>
          </p>
        )}
        <div
          role="status"
          className="space-y-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 p-4 text-xs text-warning-foreground"
        >
          <p className="flex items-center gap-1.5 font-medium">
            <AlertTriangle className="size-4 shrink-0" aria-hidden="true" />
            <span>Parse error: {parseError}</span>
          </p>
          <p className="text-foreground">
            No parser rows were built for this capture. The Content tab still shows the kept text.
          </p>
        </div>
      </div>
    );
  }

  const coverageParts: string[] = [];
  for (const reply of [docQuery.data, primaryCountQuery.data, embeddedJsonCountQuery.data, rowsQuery.data]) {
    const text = reply?.coverage?.trim();
    if (text && !coverageParts.includes(text)) coverageParts.push(text);
  }
  const coverageText = coverageParts.join(" · ");

  const indexingUncertain = Boolean(
    docQuery.data.indexingUncertain ||
      primaryCountQuery.data?.indexingUncertain ||
      embeddedJsonCountQuery.data?.indexingUncertain ||
      rowsQuery.data?.indexingUncertain,
  );

  const activeCount = activeTable === baseTable ? primaryCount : embeddedJsonCount;
  const showEmbeddedPill = supportsEmbeddedJson && embeddedJsonCount !== null && embeddedJsonCount > 0;

  function selectTable(nextTable: RowsTable) {
    setViewState({ key: targetKey, table: nextTable, offset: 0, selectedIndex: null });
  }

  function changeOffset(nextOffset: number) {
    setViewState({
      key: targetKey,
      table: activeTable,
      offset: Math.max(0, nextOffset),
      selectedIndex: null,
    });
  }

  function retryAll() {
    if (rowsQuery.isError) void rowsQuery.refetch();
    if (primaryCountQuery.isError) void primaryCountQuery.refetch();
    if (supportsEmbeddedJson && embeddedJsonCountQuery.isError) void embeddedJsonCountQuery.refetch();
  }

  const primaryLabel = primaryCount === null ? baseTable : `${baseTable} (${count(primaryCount, "row")})`;
  const embeddedLabel = embeddedJsonCount === null ? "json" : `json (${formatNumber(embeddedJsonCount)} embedded)`;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--control-radius)] border bg-panel px-3 py-2 text-xs">
        <div className="flex flex-wrap items-center gap-1.5">
          {showEmbeddedPill ? (
            <div role="tablist" aria-label="Indexed tables" className="inline-flex items-center gap-1 rounded-[var(--control-radius)] bg-muted p-0.5">
              <button
                type="button"
                role="tab"
                aria-selected={activeTable === baseTable}
                onClick={() => selectTable(baseTable)}
                className={`rounded-[calc(var(--control-radius)-1px)] px-2.5 py-1 font-mono text-xs font-medium transition-colors ${
                  activeTable === baseTable
                    ? "bg-panel text-foreground shadow-xs dark:bg-selected"
                    : "text-muted-foreground hover:text-foreground"
                }`}
              >
                {primaryLabel}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeTable === "json"}
                onClick={() => selectTable("json")}
                className={`rounded-[calc(var(--control-radius)-1px)] px-2.5 py-1 font-mono text-xs font-medium transition-colors ${
                  activeTable === "json"
                    ? "bg-panel text-foreground shadow-xs dark:bg-selected"
                    : "text-muted-foreground hover:text-foreground"
                }`}
              >
                {embeddedLabel}
              </button>
            </div>
          ) : (
            <span className="font-mono font-medium text-foreground">{primaryLabel}</span>
          )}
          {coverageText && !indexingUncertain && !rowsQuery.isError && (
            <span className="pl-1 text-[11px] text-muted-foreground">{coverageText}</span>
          )}
        </div>

        <Button
          type="button"
          size="xs"
          variant="outline"
          onClick={() => openQuery(rowsDraftSql(hit.site, capture.id, activeTable))}
        >
          <SquareTerminal />
          Open in SQL
        </Button>
      </div>

      {indexingUncertain && (
        <p
          role="status"
          className="flex items-center gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground"
        >
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="wrap-anywhere">
            {coverageText || "Indexing is still catching up. Check indexing before ruling out rows."}
          </span>
        </p>
      )}

      {(primaryCountQuery.isError || (supportsEmbeddedJson && embeddedJsonCountQuery.isError)) && !rowsQuery.isError && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground"
        >
          <span className="wrap-anywhere">
            Could not load row count: {errorText(primaryCountQuery.error ?? embeddedJsonCountQuery.error)}
          </span>
          <Button type="button" size="xs" variant="outline" onClick={retryAll}>
            Try again
          </Button>
        </div>
      )}

      {rowsQuery.isError ? (
        <div
          role="alert"
          className="space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs"
        >
          <p className="font-medium text-destructive-foreground">Could not load {activeTable} rows</p>
          <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(rowsQuery.error)}</p>
          <Button type="button" size="xs" variant="outline" onClick={retryAll}>
            Try again
          </Button>
        </div>
      ) : rowsQuery.isPending ? (
        <div role="status" className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
          <Loader2 className="size-4 animate-spin" aria-hidden="true" />
          <span>Loading {activeTable} rows…</span>
        </div>
      ) : rows.length === 0 ? (
        <div className="rounded-[var(--control-radius)] border bg-panel p-4 text-xs text-muted-foreground">
          {indexingUncertain
            ? "No rows indexed yet. Check indexing before ruling out rows for this capture."
            : `No indexed ${activeTable} rows for this capture.`}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-[var(--control-radius)] border bg-panel">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-1.5 text-[11px] text-muted-foreground">
            <span>
              Rows {formatNumber(offset + 1)}–{formatNumber(offset + rows.length)}
              {activeCount !== null ? ` of ${formatNumber(activeCount)}` : ""}
            </span>
            {(offset > 0 || hasMore) && (
              <div className="flex items-center gap-1.5">
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  disabled={offset === 0}
                  onClick={() => changeOffset(offset - ROWS_PAGE_SIZE)}
                >
                  Previous
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  disabled={!hasMore}
                  onClick={() => changeOffset(offset + ROWS_PAGE_SIZE)}
                >
                  Next
                </Button>
              </div>
            )}
          </div>

          <DataTable
            label={`Indexed ${activeTable} rows`}
            rows={rows}
            columns={columns}
            rowKey={(row) => String(row.index)}
            selectedKey={selectedIndex === null ? null : String(selectedIndex)}
            onSelect={(row) =>
              setViewState({
                key: targetKey,
                table: activeTable,
                offset,
                selectedIndex: row.index,
              })
            }
          />

          {selectedRow && (
            <section
              aria-label="Selected row"
              className="relative max-h-48 shrink-0 overflow-auto border-t bg-panel px-4 py-3"
            >
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                onClick={() =>
                  setViewState({
                    key: targetKey,
                    table: activeTable,
                    offset,
                    selectedIndex: null,
                  })
                }
                className="absolute top-2 right-2"
                aria-label="Close"
                title="Close"
              >
                <X />
              </Button>
              <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 pr-8 text-xs">
                {columnSpecs.map((spec, colIndex) => (
                  <div key={spec.name} className="contents">
                    <dt className="font-mono text-muted-foreground">{spec.name}</dt>
                    <dd className="min-w-0 font-mono wrap-anywhere whitespace-pre-wrap select-text">
                      <Cell value={selectedRow.values[colIndex]} />
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          )}
        </div>
      )}
    </div>
  );
}
