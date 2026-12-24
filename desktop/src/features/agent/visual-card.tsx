import { useQuery } from "@tanstack/react-query";
import { ArrowUpRight, Copy, Download, Maximize2, Minimize2, RefreshCw } from "lucide-react";
import { Fragment, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { Loader } from "vega";
import type { VisualizationSpec } from "vega-embed";
import { type Column, DataTable } from "@/components/data-table";
import { hourAndMinute } from "@/components/timestamp";
import { LoadingTiles } from "@/components/loading-progress";
import { CoverageStamp, parseCoverageMetrics } from "@/components/tile-meters";
import { Button } from "@/components/ui/button";
import { WorldMap, isKnownCountryCode, regionName } from "@/components/world-map";
import { control, type QueryResult, type Scope, type Value } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { copyText, exportCsv } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { barMeasure, drawTiles, fitCounts } from "@/features/agent/chart-tiles";
import {
  buildVegaLiteSpec,
  chartParts,
  chartInk,
  detectUrlColumn,
  isHttpUrl,
  rowsToObjects,
  type MapVisualSpec,
  type VisualDefinition,
} from "./visual-spec";

export type VisualCardProps = {
  itemId?: string;
  visual: VisualDefinition;
  scope: Scope;
  sqlNumber?: number;
  onOpenSql: (sql: string, newResearch?: boolean) => void;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  onResolved?: (summary: { rows: number; coverage: string; uncertain: boolean }) => void;
  chartRenderer?: (props: { spec: Record<string, unknown>; rows: Record<string, Value>[] }) => ReactNode;
};

type ViewMode = "chart" | "map" | "table" | "spec";
type SortState = { column: number; direction: "ascending" | "descending" } | null;
type IndexedRow = { index: number; values: Value[] };

const DISABLED_LOADER: Loader = {
  load: () => Promise.reject(new Error("External loading is disabled")),
  sanitize: () => Promise.reject(new Error("External loading is disabled")),
  http: () => Promise.reject(new Error("External loading is disabled")),
  file: () => Promise.reject(new Error("External loading is disabled")),
};

export const VEGA_EMBED_OPTIONS = {
  mode: "vega-lite" as const,
  renderer: "svg" as const,
  actions: false as const,
  ast: true as const,
  loader: DISABLED_LOADER,
};

function readDarkTheme(): boolean {
  if (typeof document !== "undefined" && document.documentElement.classList.contains("dark")) {
    return true;
  }
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches;
  }
  return false;
}

function useDarkTheme(): boolean {
  const [dark, setDark] = useState<boolean>(readDarkTheme);

  useEffect(() => {
    const sync = () => setDark(readDarkTheme());
    const media = typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)")
      : null;
    media?.addEventListener?.("change", sync);

    let observer: MutationObserver | null = null;
    if (typeof MutationObserver !== "undefined" && typeof document !== "undefined") {
      observer = new MutationObserver(sync);
      observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    }

    sync();
    return () => {
      media?.removeEventListener?.("change", sync);
      observer?.disconnect();
    };
  }, []);

  return dark;
}

function compareValues(a: Value, b: Value): number {
  if (a === b) return 0;
  if (a === null) return 1;
  if (b === null) return -1;
  if (typeof a === "number" && typeof b === "number") return a - b;
  if (typeof a === "boolean" && typeof b === "boolean") return Number(a) - Number(b);
  return String(a).localeCompare(String(b), undefined, { numeric: true });
}

function parseNumericValue(value: Value): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function normalizeCountryCode(value: Value): string | null {
  if (typeof value !== "string") return null;
  const code = value.trim().toUpperCase();
  if (code.length !== 2 || !isKnownCountryCode(code)) return null;
  return code;
}

type MapAggregation = {
  missingColumn: string | null;
  values: Map<string, number | null>;
  labels: Map<string, string>;
  unmappedRows: number;
  countryColumnIndex: number;
};

function aggregateMap(result: QueryResult, spec: MapVisualSpec): MapAggregation {
  const countryColumnIndex = result.columns.indexOf(spec.country_column);
  if (countryColumnIndex < 0) {
    return { missingColumn: spec.country_column, values: new Map(), labels: new Map(), unmappedRows: 0, countryColumnIndex: -1 };
  }
  const valueColumnIndex = result.columns.indexOf(spec.value_column);
  if (valueColumnIndex < 0) {
    return { missingColumn: spec.value_column, values: new Map(), labels: new Map(), unmappedRows: 0, countryColumnIndex };
  }
  const labelColumnIndex = spec.label_column ? result.columns.indexOf(spec.label_column) : -1;

  const values = new Map<string, number | null>();
  const labels = new Map<string, string>();
  let unmappedRows = 0;

  for (const row of result.rows) {
    const code = normalizeCountryCode(row[countryColumnIndex] ?? null);
    if (!code) {
      unmappedRows++;
      continue;
    }
    const numeric = parseNumericValue(row[valueColumnIndex] ?? null);
    const current = values.get(code);
    if (numeric !== null) {
      values.set(code, (current ?? 0) + numeric);
    } else if (current === undefined) {
      values.set(code, null);
    }
    if (labelColumnIndex >= 0 && !labels.has(code)) {
      const label = row[labelColumnIndex];
      if (typeof label === "string" && label.trim().length > 0) {
        labels.set(code, label.trim());
      }
    }
  }

  return { missingColumn: null, values, labels, unmappedRows, countryColumnIndex };
}

function formatMapMetric(value: number | null, unit?: string): string {
  if (value === null) return "Unknown";
  const formatted = formatNumber(value);
  return unit ? `${formatted} ${unit}` : formatted;
}

export function VisualCard({
  itemId,
  visual,
  scope,
  sqlNumber,
  onOpenSql,
  onOpenUrl,
  onResolved,
  chartRenderer,
}: VisualCardProps) {
  const [view, setView] = useState<ViewMode>(visual.kind);
  const [expanded, setExpanded] = useState(false);
  const [selectedCountry, setSelectedCountry] = useState<string | null>(null);
  const [sort, setSort] = useState<SortState>(null);
  const dark = useDarkTheme();

  useEffect(() => {
    setView(visual.kind);
    setSelectedCountry(null);
    setSort(null);
  }, [visual.kind, visual.sql]);

  const query = useQuery({
    queryKey: ["agent-visual", scope, itemId ?? "", visual.kind, visual.sql],
    queryFn: ({ signal }) => control.sql(visual.sql, signal, scope),
    networkMode: "always",
    retry: false,
    staleTime: Infinity,
  });

  const onResolvedRef = useRef(onResolved);
  onResolvedRef.current = onResolved;

  useEffect(() => {
    if (!query.data) return;
    onResolvedRef.current?.({
      rows: query.data.rows.length,
      coverage: query.data.coverage,
      uncertain: query.data.indexingUncertain,
    });
  }, [query.data]);

  const result = query.data;
  const coverageMetrics = useMemo(
    () => (result ? parseCoverageMetrics(result.coverage, result.indexingUncertain) : null),
    [result],
  );
  const rowObjects = useMemo(() => (result ? rowsToObjects(result) : []), [result]);

  const chartSpecResult = useMemo<{ specs: Record<string, unknown>[]; error: string | null }>(() => {
    if (visual.kind !== "chart" || !result) return { specs: [], error: null };
    try {
      const specs = chartParts(visual.spec).map((part) => buildVegaLiteSpec(part, rowObjects, dark));
      if (expanded) {
        for (const built of specs) {
          const baseHeight = typeof built.height === "number" ? built.height : 240;
          built.height = Math.max(420, baseHeight);
        }
      }
      return { specs, error: null };
    } catch (error: unknown) {
      return { specs: [], error: error instanceof Error ? error.message : String(error) };
    }
  }, [visual, result, rowObjects, dark, expanded]);

  const mapData = useMemo(() => {
    if (visual.kind !== "map" || !result) return null;
    return aggregateMap(result, visual.spec);
  }, [visual, result]);

  const visibleTableRows = useMemo<IndexedRow[]>(() => {
    if (!result) return [];
    let rows = result.rows.map((values, index) => ({ index, values }));
    const countryCol = mapData?.countryColumnIndex ?? -1;
    if (visual.kind === "map" && selectedCountry && countryCol >= 0) {
      rows = rows.filter((row) => normalizeCountryCode(row.values[countryCol] ?? null) === selectedCountry);
    }
    if (sort) {
      const direction = sort.direction === "ascending" ? 1 : -1;
      rows = [...rows].sort((a, b) => direction * compareValues(a.values[sort.column] ?? null, b.values[sort.column] ?? null));
    }
    return rows;
  }, [result, visual.kind, selectedCountry, mapData?.countryColumnIndex, sort]);

  const isCountryFiltered = Boolean(visual.kind === "map" && selectedCountry && (mapData?.countryColumnIndex ?? -1) >= 0);

  const sqlTag = sqlNumber !== undefined ? `SQL #${sqlNumber}` : "SQL";
  const primaryLabel = visual.kind === "chart" ? "Chart" : visual.kind === "map" ? "Map" : null;

  return (
    <section
      aria-label={visual.title}
      data-expanded={expanded ? "true" : "false"}
      className="flex flex-col overflow-hidden rounded-xl border bg-card text-card-foreground"
    >
      <header className="flex flex-wrap items-center justify-between gap-2 border-b px-3.5 py-2">
        <h3 className="min-w-0 truncate text-[13px] font-medium">{visual.title}</h3>
        <div className="flex shrink-0 items-center gap-1.5">
          {primaryLabel && (
            <div role="group" aria-label="Visualisation view" className="flex rounded-md border bg-accent p-0.5">
              <Button
                type="button"
                size="xs"
                variant="segment"
                aria-pressed={view === visual.kind}
                onClick={() => setView(visual.kind)}
                className="h-5"
              >
                {primaryLabel}
              </Button>
              <Button
                type="button"
                size="xs"
                variant="segment"
                aria-pressed={view === "table"}
                onClick={() => setView("table")}
                className="h-5"
              >
                Table
              </Button>
              {visual.kind === "chart" && (
                <Button
                  type="button"
                  size="xs"
                  variant="segment"
                  aria-pressed={view === "spec"}
                  onClick={() => setView("spec")}
                  className="h-5"
                >
                  Spec
                </Button>
              )}
            </div>
          )}
          <Button
            type="button"
            size="icon-xs"
            variant="ghost"
            disabled={query.isFetching}
            onClick={() => void query.refetch()}
            aria-label="Refresh visualisation"
            title="Refresh"
          >
            <RefreshCw className={query.isFetching ? "animate-spin" : undefined} />
          </Button>
          <Button
            type="button"
            size="icon-xs"
            variant="ghost"
            aria-pressed={expanded}
            onClick={() => setExpanded((current) => !current)}
            aria-label={expanded ? "Collapse visualisation" : "Expand visualisation"}
            title={expanded ? "Collapse" : "Expand"}
          >
            {expanded ? <Minimize2 /> : <Maximize2 />}
          </Button>
          {result && visibleTableRows.length > 0 && (
            <Button
              type="button"
              size="icon-xs"
              variant="ghost"
              onClick={() => {
                const slug = visual.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "visual";
                void exportCsv(
                  `owc-${slug}.csv`,
                  toCsv(
                    result.columns,
                    visibleTableRows.map((row) => row.values),
                  ),
                );
              }}
              aria-label={`Export ${visibleTableRows.length} rows as CSV`}
              title={isCountryFiltered ? `Export ${visibleTableRows.length} filtered rows as CSV` : `Export ${visibleTableRows.length} rows as CSV`}
            >
              <Download />
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={(event) => onOpenSql(visual.sql, event.metaKey || event.ctrlKey)}
            className="text-muted-foreground hover:text-foreground"
          >
            SQL
            <ArrowUpRight />
          </Button>
        </div>
      </header>

      <div className="min-h-0 flex-1">
        {query.isError ? (
          <div role="alert" className="space-y-2 px-4 py-4 text-xs">
            <p className="text-destructive-foreground">
              Could not run SQL for this visualisation. {query.error instanceof Error ? query.error.message : String(query.error)}
            </p>
            <div className="flex flex-wrap gap-2">
              <Button type="button" size="xs" variant="outline" onClick={() => void query.refetch()}>
                Retry
              </Button>
              <Button type="button" size="xs" variant="outline" onClick={(event) => onOpenSql(visual.sql, event.metaKey || event.ctrlKey)}>
                Inspect SQL
                <ArrowUpRight />
              </Button>
            </div>
          </div>
        ) : !result ? (
          <div
            role="status"
            className={
              visual.kind === "chart" || visual.kind === "map"
                ? "flex min-h-[260px] items-center justify-center gap-2 px-4 py-10 text-xs text-muted-foreground"
                : "flex items-center justify-center gap-2 px-4 py-10 text-xs text-muted-foreground"
            }
          >
            <LoadingTiles />
            <span>Running SQL query…</span>
          </div>
        ) : result.rows.length === 0 ? (
          <div className="space-y-1 px-4 py-8 text-center text-xs">
            <p className="font-medium text-foreground">No rows</p>
            <p className="text-muted-foreground">
              {result.indexingUncertain
                ? "Indexing is still catching up or some holders did not answer. Check coverage below before ruling out matches."
                : "No matches in the rows covered by this query."}
            </p>
          </div>
        ) : view === "chart" && visual.kind === "chart" ? (
          <div className="px-3 py-2.5">
            {chartSpecResult.error || chartSpecResult.specs.length === 0 ? (
              <ChartFallback
                message={chartSpecResult.error ?? "Invalid chart specification."}
                onSwitchToTable={() => setView("table")}
                onOpenSql={() => onOpenSql(visual.sql)}
              />
            ) : chartRenderer ? (
              chartSpecResult.specs.map((spec, index) => <Fragment key={index}>{chartRenderer({ spec, rows: rowObjects })}</Fragment>)
            ) : (
              <div className="space-y-4">
                {chartSpecResult.specs.map((spec, index) => (
                  <VegaChart
                    key={index}
                    spec={spec}
                    dark={dark}
                    onSwitchToTable={() => setView("table")}
                    onOpenSql={() => onOpenSql(visual.sql)}
                  />
                ))}
              </div>
            )}
          </div>
        ) : view === "map" && visual.kind === "map" && mapData ? (
          <div className="space-y-2 p-3">
            {mapData.missingColumn ? (
              <div role="alert" className="space-y-2 text-xs">
                <p className="text-destructive-foreground">
                  Map column &ldquo;{mapData.missingColumn}&rdquo; was not returned by the SQL query.
                </p>
                <Button type="button" size="xs" variant="outline" onClick={() => setView("table")}>
                  View table
                </Button>
              </div>
            ) : (
              <>
                <WorldMap
                  values={mapData.values}
                  selected={selectedCountry ?? ""}
                  onSelect={(code) => setSelectedCountry((current) => (current === code ? null : code))}
                  formatValue={(value) => formatMapMetric(value, visual.spec.unit)}
                  formatLabel={(code) => mapData.labels.get(code) ?? regionName(code)}
                  legendNoDataLabel="Faint: no reading · Map: Natural Earth"
                  ariaLabel={`${visual.title} world map`}
                  className={expanded ? "h-96" : "h-60"}
                />
                {selectedCountry && (
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/40 px-2.5 py-1.5 text-xs">
                    <span>
                      Selected:{" "}
                      <strong>{mapData.labels.get(selectedCountry) ?? regionName(selectedCountry)}</strong> ·{" "}
                      {formatMapMetric(mapData.values.get(selectedCountry) ?? null, visual.spec.unit)}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <Button type="button" size="xs" variant="outline" onClick={() => setView("table")}>
                        Show rows in table
                      </Button>
                      <Button type="button" size="xs" variant="ghost" onClick={() => setSelectedCountry(null)}>
                        Clear
                      </Button>
                    </div>
                  </div>
                )}
                {mapData.unmappedRows > 0 && (
                  <p className="text-[11px] text-muted-foreground">
                    {count(mapData.unmappedRows, "row")} with unmapped or unknown country codes not shown on the map.
                  </p>
                )}
              </>
            )}
          </div>
        ) : view === "spec" && visual.kind === "chart" ? (
          <div className="space-y-2 p-3">
            <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
              <span>Vega-Lite specification</span>
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => copyText(JSON.stringify(visual.spec, null, 2))}
              >
                <Copy />
                Copy spec
              </Button>
            </div>
            <pre className="max-h-72 overflow-auto rounded-md border bg-panel p-3 font-mono text-[11px] leading-relaxed whitespace-pre-wrap select-text">
              {JSON.stringify(visual.spec, null, 2)}
            </pre>
          </div>
        ) : (
          <VisualTable
            result={result}
            visual={visual}
            expanded={expanded}
            sort={sort}
            onSortChange={setSort}
            selectedCountry={visual.kind === "map" ? selectedCountry : null}
            countryColumnIndex={mapData?.countryColumnIndex ?? -1}
            countryLabel={
              selectedCountry ? (mapData?.labels.get(selectedCountry) ?? regionName(selectedCountry)) : null
            }
            onClearCountry={() => setSelectedCountry(null)}
            onOpenUrl={onOpenUrl}
          />
        )}
      </div>

      {result && coverageMetrics && (
        <footer
          role="status"
          className={`type-telemetry flex flex-wrap items-center justify-between gap-2 border-t px-3.5 py-2 text-[11px] ${
            result.indexingUncertain ? "bg-warning/[0.06]" : ""
          }`}
        >
          <span className="inline-flex items-center gap-1.5 text-muted-foreground">
            <span className="type-tag text-foreground">{sqlTag}</span>
            <span aria-hidden="true">·</span>
            <span>
              {isCountryFiltered
                ? `${formatNumber(visibleTableRows.length)} of ${count(result.rows.length, "row")}`
                : count(result.rows.length, "row")}
            </span>
            {query.dataUpdatedAt > 0 && (
              <>
                <span aria-hidden="true">·</span>
                <span>
                  ran{" "}
                  {hourAndMinute(query.dataUpdatedAt)}
                </span>
              </>
            )}
          </span>
          <CoverageStamp metrics={coverageMetrics} />
        </footer>
      )}
    </section>
  );
}

function ChartFallback({
  message,
  onSwitchToTable,
  onOpenSql,
}: {
  message: string;
  onSwitchToTable: () => void;
  onOpenSql: () => void;
}) {
  return (
    <div role="alert" className="space-y-2 rounded-md border bg-muted/30 p-3 text-xs">
      <p className="text-destructive-foreground">Could not render chart. {message}</p>
      <p className="text-muted-foreground">You can inspect the underlying rows in the table view or open the SQL query.</p>
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="xs" variant="outline" onClick={onSwitchToTable}>
          View table
        </Button>
        <Button type="button" size="xs" variant="outline" onClick={onOpenSql}>
          SQL
          <ArrowUpRight />
        </Button>
      </div>
    </div>
  );
}

export function VegaChart({
  spec,
  dark,
  onSwitchToTable,
  onOpenSql,
}: {
  spec: Record<string, unknown>;
  dark: boolean;
  onSwitchToTable: () => void;
  onOpenSql: () => void;
}) {
  const [tileNote, setTileNote] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const [renderError, setRenderError] = useState<string | null>(null);
  const [rendered, setRendered] = useState(false);

  useEffect(() => {
    let cancelled = false;
    let finalize: (() => void) | null = null;
    setRenderError(null);
    setRendered(false);
    setTileNote(null);

    const mount = async () => {
      const target = containerRef.current;
      if (!target) return;
      try {
        const mod = await import("vega-embed");
        if (cancelled) return;
        const embed = mod.default;
        const embedded = await embed(target, spec as VisualizationSpec, VEGA_EMBED_OPTIONS);
        if (cancelled) {
          embedded.finalize();
          return;
        }
        finalize = embedded.finalize;
        const measure = barMeasure(spec);
        if (measure) {
          const { view } = embedded;
          const draw = () => {
            if (!cancelled) setTileNote(drawTiles(view, target, measure, chartInk(dark)));
          };
          await fitCounts(view, spec, measure);
          draw();
          for (const signal of ["width", "height"]) view.addSignalListener(signal, () => view.runAfter(draw));
        }
        setRendered(true);
      } catch (error: unknown) {
        if (!cancelled) {
          setRenderError(error instanceof Error ? error.message : String(error));
        }
      }
    };

    void mount();

    return () => {
      cancelled = true;
      finalize?.();
    };
  }, [spec, dark]);

  if (renderError) {
    return <ChartFallback message={renderError} onSwitchToTable={onSwitchToTable} onOpenSql={onOpenSql} />;
  }

  return (
    <>
      <div ref={containerRef} className={rendered ? "w-full overflow-x-auto" : "min-h-[240px] w-full overflow-x-auto"} />
      {tileNote && <p className="type-telemetry pt-1.5 text-[10.5px] text-muted-foreground">{tileNote}</p>}
    </>
  );
}

function VisualTable({
  result,
  visual,
  expanded,
  sort,
  onSortChange,
  selectedCountry,
  countryColumnIndex,
  countryLabel,
  onClearCountry,
  onOpenUrl,
}: {
  result: QueryResult;
  visual: VisualDefinition;
  expanded: boolean;
  sort: SortState;
  onSortChange: (next: SortState) => void;
  selectedCountry: string | null;
  countryColumnIndex: number;
  countryLabel: string | null;
  onClearCountry: () => void;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
}) {
  const explicitUrlColumn = visual.kind === "table" ? visual.spec.url_column : undefined;
  const urlColumnIndex = useMemo(
    () => detectUrlColumn(result.columns, result.rows, explicitUrlColumn),
    [result.columns, result.rows, explicitUrlColumn],
  );

  const visibleRows = useMemo<IndexedRow[]>(() => {
    let rows = result.rows.map((values, index) => ({ index, values }));
    if (selectedCountry && countryColumnIndex >= 0) {
      rows = rows.filter((row) => normalizeCountryCode(row.values[countryColumnIndex] ?? null) === selectedCountry);
    }
    if (sort) {
      const direction = sort.direction === "ascending" ? 1 : -1;
      rows = [...rows].sort((a, b) => direction * compareValues(a.values[sort.column] ?? null, b.values[sort.column] ?? null));
    }
    return rows;
  }, [result.rows, selectedCountry, countryColumnIndex, sort]);

  const columns = useMemo<Column<IndexedRow>[]>(
    () =>
      result.columns.map((name, columnIndex) => {
        const isNumeric = result.rows.some((row) => typeof row[columnIndex] === "number");
        const isUrl = columnIndex === urlColumnIndex;
        return {
          key: `${columnIndex}:${name}`,
          header: name,
          align: isNumeric && !isUrl ? "right" : undefined,
          fill: isUrl ? true : undefined,
          className: isUrl ? "font-mono" : isNumeric ? "font-mono max-w-[32ch]" : "max-w-[32ch]",
          sort: {
            direction: sort?.column === columnIndex ? sort.direction : undefined,
            toggle: () =>
              onSortChange(
                sort?.column === columnIndex
                  ? {
                      column: columnIndex,
                      direction: sort.direction === "ascending" ? "descending" : "ascending",
                    }
                  : { column: columnIndex, direction: "ascending" },
              ),
          },
          cell: (row) => {
            const value = row.values[columnIndex] ?? null;
            if (isUrl && isHttpUrl(value)) {
              const url = value.trim();
              const displayUrl = url.replace(/^https?:\/\//i, "");
              return (
                <button
                  type="button"
                  className="inline-flex max-w-full items-center gap-1 text-left font-mono text-info-foreground hover:underline"
                  title={url}
                  aria-label={`Browse ${url}`}
                  onClick={(event) => onOpenUrl(url, event.metaKey || event.ctrlKey)}
                >
                  <span className="min-w-0 truncate">{displayUrl}</span>
                  <ArrowUpRight className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
                </button>
              );
            }
            if (value === null) return <span className="font-mono text-[11px] italic text-muted-foreground/70">null</span>;
            if (typeof value === "number") return formatNumber(value);
            return String(value);
          },
        };
      }),
    [result, urlColumnIndex, sort, onSortChange, onOpenUrl],
  );

  return (
    <div className="flex flex-col">
      {selectedCountry && countryLabel && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-3 py-1.5 text-xs">
          <span>
            Filtered to <strong>{countryLabel}</strong> ({count(visibleRows.length, "row")})
          </span>
          <Button type="button" size="xs" variant="ghost" onClick={onClearCountry}>
            Clear filter
          </Button>
        </div>
      )}
      <div
        className={
          expanded
            ? "flex max-h-[32rem] flex-col [&_tbody_tr:last-child_td]:border-b-0"
            : "flex max-h-72 flex-col [&_tbody_tr:last-child_td]:border-b-0"
        }
      >
        <DataTable
          label={`${visual.title} table`}
          rows={visibleRows}
          columns={columns}
          rowKey={(row) => String(row.index)}
        />
      </div>
    </div>
  );
}
