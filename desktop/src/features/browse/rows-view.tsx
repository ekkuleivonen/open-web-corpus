import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, Download, SquareTerminal, X } from "lucide-react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { useMemo, useState } from "react";
import { useOpenQuery } from "@/app/session";
import { useOptionalResearch } from "@/app/research";
import { type Column, DataTable } from "@/components/data-table";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { Selection } from "@/features/agent/bridge";
import { buildRowContextChip, rowFields } from "@/features/agent/state";
import { control, type OmniboxHit, type Scope, type Value } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { formatSqlCoverage } from "./history";
import { MAX_SELECTIONS, selectionKey } from "./selection";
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
    { name: "kind", className: "font-sans" },
    { name: "name", className: "font-sans" },
    { name: "attributes", className: "font-mono max-w-[36ch]" },
    { name: "text", fill: true, className: "font-sans" },
  ],
  json: [
    { name: "value_index", align: "right", className: "font-mono" },
    { name: "parent_index", align: "right", className: "font-mono" },
    { name: "path", className: "font-mono max-w-[36ch]" },
    { name: "array_indices", className: "font-mono" },
    { name: "kind", className: "font-sans" },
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
    return "This capture failed with no response body, so no indexed rows exist.";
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
  selections?: readonly Selection[];
  onSelectionsChange?: (selections: Selection[]) => void;
};

const NO_SELECTIONS: readonly Selection[] = [];

export function RowsView({
  scope,
  hit,
  capture,
  refreshTick = 0,
  selections = NO_SELECTIONS,
  onSelectionsChange,
}: RowsViewProps) {
  const research = useOptionalResearch();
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
  const [filterState, setFilterState] = useState<{ key: string; text: string }>({ key: targetKey, text: "" });
  const filterKey = `${targetKey}:${viewState.key === targetKey ? viewState.table : (baseTable ?? "dom")}`;
  const filterText = filterState.key === filterKey ? filterState.text : "";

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
  const pageRows = useMemo<IndexedRow[]>(
    () => (hasMore ? rawRows.slice(0, ROWS_PAGE_SIZE) : rawRows).map((values, index) => ({ index: offset + index, values })),
    [hasMore, offset, rawRows],
  );
  const rows = useMemo<IndexedRow[]>(() => {
    const q = filterText.trim().toLowerCase();
    if (!q) return pageRows;
    return pageRows.filter((row) =>
      row.values.some((cell) => cell !== null && String(cell).toLowerCase().includes(q)),
    );
  }, [pageRows, filterText]);

  const columnSpecs = TABLE_COLUMNS[activeTable];
  const columns = useMemo<Column<IndexedRow>[]>(() => {
    const names = columnSpecs.map((spec) => spec.name);
    const kept = new Set(selections.map(selectionKey));
    const indexCell = (row: IndexedRow) => {
      const value = <Cell value={row.values[0]} />;
      if (!onSelectionsChange) return value;
      const selection: Selection = { kind: "row", table: activeTable, fields: rowFields(names, row.values) };
      const key = selectionKey(selection);
      const checked = kept.has(key);
      return (
        <span className="flex items-center justify-between gap-2">
          <input
            type="checkbox"
            aria-label={`Select ${activeTable} row ${String(row.values[0])} to extract`}
            checked={checked}
            disabled={!checked && selections.length >= MAX_SELECTIONS}
            onMouseDown={(event) => event.stopPropagation()}
            onKeyDown={(event) => event.stopPropagation()}
            onChange={() =>
              onSelectionsChange(
                checked ? selections.filter((item) => selectionKey(item) !== key) : [...selections, selection],
              )
            }
          />
          {value}
        </span>
      );
    };
    return columnSpecs.map((spec, columnIndex) => ({
        key: `${activeTable}:${spec.name}`,
        header: spec.name,
        align: spec.align,
        fill: spec.fill,
        className: spec.className,
        cell: columnIndex === 0 ? indexCell : (row) => <Cell value={row.values[columnIndex]} />,
      }));
  }, [activeTable, columnSpecs, selections, onSelectionsChange]);

  const selectedRow = selectedIndex === null ? null : rows.find((row) => row.index === selectedIndex) ?? null;

  if (!capture.hasBody) {
    return (
      <div className="p-6 text-xs text-muted-foreground">
        {noBodyReason(capture)}
      </div>
    );
  }

  if (baseTable === null) {
    return (
      <div className="p-6 text-xs text-muted-foreground">
        Unparsed format{capture.mediaType ? ` (${capture.mediaType})` : ""} — no indexed parser rows were built for this capture. The Content tab still displays the kept text.
      </div>
    );
  }

  if (docQuery.isError) {
    return (
      <div className="p-6">
        <div role="alert" className="max-w-xl space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs">
          <p className="font-medium text-destructive-foreground">Could not check document parse status</p>
          <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(docQuery.error)}</p>
          <Button type="button" size="xs" variant="outline" onClick={() => void docQuery.refetch()}>
            Try again
          </Button>
        </div>
      </div>
    );
  }

  if (docQuery.isPending) {
    return (
      <div role="status" className="flex items-center gap-2 p-6 text-xs text-muted-foreground">
        <LoadingTiles />
        <span>Loading rows…</span>
      </div>
    );
  }

  if (parseError !== null) {
    const docCoverage = formatSqlCoverage([docQuery.data]);
    return (
      <div className="flex min-h-0 flex-1 flex-col overflow-auto">
        {docCoverage && docCoverage.uncertain && (
          <p
            role="status"
            className="flex shrink-0 items-center gap-1.5 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
          >
            <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">{docCoverage.text}</span>
          </p>
        )}
        <div className="p-6">
          <div
            role="status"
            className="max-w-xl space-y-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 p-4 text-xs text-warning-foreground"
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
      </div>
    );
  }

  const coverage = formatSqlCoverage([
    docQuery.data,
    primaryCountQuery.data,
    embeddedJsonCountQuery.data,
    rowsQuery.data,
  ]);
  const indexingUncertain = Boolean(coverage?.uncertain);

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

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-2 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          {showEmbeddedPill ? (
            <div role="tablist" aria-label="Indexed tables" className="flex shrink-0 rounded-md border bg-accent p-0.5">
              <Button
                type="button"
                size="xs"
                variant="segment"
                role="tab"
                aria-selected={activeTable === baseTable}
                aria-pressed={activeTable === baseTable}
                onClick={() => selectTable(baseTable)}
              >
                <span className="font-mono font-semibold">{baseTable}</span>
                {primaryCount !== null && (
                  <>
                    {" "}
                    <span className="font-sans font-normal text-muted-foreground">{formatNumber(primaryCount)}</span>
                  </>
                )}
              </Button>
              <Button
                type="button"
                size="xs"
                variant="segment"
                role="tab"
                aria-selected={activeTable === "json"}
                aria-pressed={activeTable === "json"}
                onClick={() => selectTable("json")}
              >
                <span className="font-mono font-semibold">json</span>
                {embeddedJsonCount !== null && (
                  <>
                    {" "}
                    <span className="font-sans font-normal text-muted-foreground">
                      {formatNumber(embeddedJsonCount)} embedded
                    </span>
                  </>
                )}
              </Button>
            </div>
          ) : (
            <span className="inline-flex items-baseline gap-1.5 text-xs">
              <span className="font-mono font-semibold text-foreground">{baseTable}</span>
              {primaryCount !== null && (
                <>
                  {" "}
                  <span className="text-muted-foreground">{count(primaryCount, "row")}</span>
                </>
              )}
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Input
            type="search"
            aria-label="Filter these rows"
            placeholder="Filter these rows…"
            value={filterText}
            onChange={(event) => setFilterState({ key: filterKey, text: event.target.value })}
            className="h-7 w-44 text-xs"
          />
          {rows.length > 0 && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              onClick={() =>
                void exportCsv(
                  `owc-${activeTable}-${hit.site}.csv`,
                  toCsv(
                    columnSpecs.map((spec) => spec.name),
                    rows.map((row) => row.values),
                  ),
                )
              }
            >
              <Download />
              {filterText.trim() ? `Export ${rows.length} matches` : `Export ${rows.length} rows`}
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={(event) => {
              const sql = rowsDraftSql(hit.site, capture.id, activeTable);
              if (research) {
                research.openSql(sql, { newResearch: event.metaKey || event.ctrlKey });
                return;
              }
              openQuery(sql);
            }}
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
            {coverage?.text || "Indexing is still catching up. Check indexing before ruling out rows."}
          </span>
        </p>
      )}

      {(primaryCountQuery.isError || (supportsEmbeddedJson && embeddedJsonCountQuery.isError)) && !rowsQuery.isError && (
        <div
          role="alert"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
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
        <div className="p-6">
          <div
            role="alert"
            className="max-w-xl space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs"
          >
            <p className="font-medium text-destructive-foreground">Could not load {activeTable} rows</p>
            <p className="font-mono text-muted-foreground wrap-anywhere select-text">{errorText(rowsQuery.error)}</p>
            <Button type="button" size="xs" variant="outline" onClick={retryAll}>
              Try again
            </Button>
          </div>
        </div>
      ) : rowsQuery.isPending ? (
        <div role="status" className="flex items-center gap-2 p-6 text-xs text-muted-foreground">
          <LoadingTiles />
          <span>Loading {activeTable} rows…</span>
        </div>
      ) : pageRows.length === 0 ? (
        <div className="p-6 text-xs text-muted-foreground">
          {indexingUncertain
            ? "No rows indexed yet. Check indexing before ruling out rows for this capture."
            : `No indexed ${activeTable} rows for this capture.`}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {rows.length === 0 ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center text-xs text-muted-foreground">
              <p>No matches in rows {formatNumber(offset + 1)}–{formatNumber(offset + pageRows.length)}.</p>
              <Button type="button" size="xs" variant="outline" onClick={() => setFilterState({ key: filterKey, text: "" })}>
                Clear filter
              </Button>
            </div>
          ) : (
            <DataTable
              label={`Indexed ${activeTable} rows`}
              rememberWidthsAs={`browse-rows-${activeTable}`}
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
          )}

          {selectedRow && (
            <section
              aria-label="Selected row"
              className="relative max-h-48 shrink-0 overflow-auto border-t bg-panel px-4 py-3"
            >
              <div className="absolute top-2 right-2 flex items-center gap-1">
                {research && (
                  <Button
                    type="button"
                    size="xs"
                    variant="outline"
                    onClick={(event) =>
                      research.openAgent({
                        contexts: [
                          buildRowContextChip({
                            url: hit.url,
                            site: hit.site,
                            title: hit.title,
                            captureId: capture.id,
                            observedAt: capture.observedAt,
                            table: activeTable,
                            columns: columnSpecs.map((spec) => spec.name),
                            values: selectedRow.values,
                          }),
                        ],
                        newResearch: event.metaKey || event.ctrlKey,
                      })
                    }
                  >
                    <AgentIcon />
                    Ask Agent
                  </Button>
                )}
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
                  aria-label="Close"
                  title="Close"
                >
                  <X />
                </Button>
              </div>
              <dl className={`grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 text-xs ${research ? "pr-32" : "pr-8"}`}>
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

          <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t px-4 py-1.5 text-xs text-muted-foreground">
            <span>
              {filterText.trim()
                ? `${count(rows.length, "match", "matches")} in rows ${formatNumber(offset + 1)}–${formatNumber(offset + pageRows.length)}`
                : `Rows ${formatNumber(offset + 1)}–${formatNumber(offset + pageRows.length)}`}
              {activeCount !== null ? ` of ${formatNumber(activeCount)}` : ""}
              <span className="ml-2 text-[11px] text-muted-foreground/80">· Select a row to inspect{onSelectionsChange ? ", or tick rows to extract" : ""}</span>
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
        </div>
      )}
    </div>
  );
}
