import type { QueryResult, Value } from "@/lib/control";
import { defaultChartHeight } from "@/features/agent/chart-tiles";

export type VisualKind = "chart" | "map" | "table";

export type MapVisualSpec = {
  country_column: string;
  value_column: string;
  label_column?: string;
  unit?: string;
};

export type TableVisualSpec = {
  url_column?: string;
  capture_column?: string;
  site_column?: string;
};

export type VisualCoverage =
  | { kind: "local"; summary: string }
  | {
      kind: "collection";
      summary: string;
      answered: number;
      expected: number;
      missing_sites: string[];
      ready_captures: number;
      archived_captures: number;
      awaiting_indexing: number;
    };

type VisualBase = {
  title: string;
  sql: string;
  columns: string[];
  total_rows: number;
  sample_rows: Value[][];
  elapsed_ms: number;
  coverage?: VisualCoverage | string;
};

export type VisualDefinition =
  | (VisualBase & { kind: "chart"; spec: Record<string, unknown> })
  | (VisualBase & { kind: "map"; spec: MapVisualSpec })
  | (VisualBase & { kind: "table"; spec: TableVisualSpec });

const CHART_SPEC_KEYS = ["mark", "layer", "vconcat", "hconcat", "concat", "facet", "repeat", "spec"] as const;
const URL_COLUMN_NAMES = new Set([
  "url",
  "page_url",
  "target_url",
  "source_url",
  "from_url",
  "to_url",
  "href",
  "link",
  "address",
  "canonical_url",
]);
const HTTP_URL_PATTERN = /^https?:\/\/\S+$/i;

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function nonEmptyString(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function optionalNonEmptyString(obj: Record<string, unknown>, field: string): string | undefined | null {
  const value = obj[field];
  if (value === undefined || value === null) return undefined;
  return nonEmptyString(value);
}

function isValue(value: unknown): value is Value {
  return value === null || typeof value === "string" || typeof value === "number" || typeof value === "boolean";
}

function parseColumns(value: unknown): string[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return null;
  if (!value.every((item) => typeof item === "string")) return null;
  return [...value];
}

function parseSampleRows(value: unknown): Value[][] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return null;
  const rows: Value[][] = [];
  for (const row of value) {
    if (!Array.isArray(row) || !row.every(isValue)) return null;
    rows.push([...row]);
  }
  return rows;
}

function parseNonNegativeNumber(value: unknown): number | null {
  if (value === undefined) return 0;
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return null;
  return value;
}

function parseCoverage(value: unknown): VisualCoverage | string | undefined | null {
  if (value === undefined || value === null) return undefined;
  if (typeof value === "string") return value;
  if (!isRecord(value) || typeof value.summary !== "string") return null;
  if (value.kind === "local") {
    return { kind: "local", summary: value.summary };
  }
  if (
    value.kind === "collection" &&
    typeof value.answered === "number" &&
    typeof value.expected === "number" &&
    Array.isArray(value.missing_sites) &&
    value.missing_sites.every((site) => typeof site === "string") &&
    typeof value.ready_captures === "number" &&
    typeof value.archived_captures === "number" &&
    typeof value.awaiting_indexing === "number"
  ) {
    return {
      kind: "collection",
      summary: value.summary,
      answered: value.answered,
      expected: value.expected,
      missing_sites: [...value.missing_sites],
      ready_captures: value.ready_captures,
      archived_captures: value.archived_captures,
      awaiting_indexing: value.awaiting_indexing,
    };
  }
  return null;
}

export function parseVisualizeOutput(raw: unknown): VisualDefinition | null {
  let candidate: unknown = raw;
  if (typeof raw === "string") {
    try {
      candidate = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (!isRecord(candidate)) return null;

  const title = nonEmptyString(candidate.title);
  const sql = nonEmptyString(candidate.sql);
  const kind = candidate.kind;
  if (!title || !sql) return null;

  const columns = parseColumns(candidate.columns);
  const total_rows = parseNonNegativeNumber(candidate.total_rows);
  const sample_rows = parseSampleRows(candidate.sample_rows);
  const elapsed_ms = parseNonNegativeNumber(candidate.elapsed_ms);
  const coverage = parseCoverage(candidate.coverage);
  if (!columns || total_rows === null || !sample_rows || elapsed_ms === null || coverage === null) return null;

  const base: VisualBase = {
    title,
    sql,
    columns,
    total_rows,
    sample_rows,
    elapsed_ms,
    ...(coverage !== undefined ? { coverage } : {}),
  };

  if (kind === "chart") {
    const spec = candidate.spec;
    if (!isRecord(spec)) return null;
    if (!CHART_SPEC_KEYS.some((key) => key in spec)) return null;
    return { ...base, kind: "chart", spec };
  }

  if (kind === "map") {
    const spec = candidate.spec;
    if (!isRecord(spec)) return null;
    const country_column = nonEmptyString(spec.country_column);
    const value_column = nonEmptyString(spec.value_column);
    const label_column = optionalNonEmptyString(spec, "label_column");
    const rawUnit = spec.unit;
    if (!country_column || !value_column || label_column === null) return null;
    if (rawUnit !== undefined && rawUnit !== null && typeof rawUnit !== "string") return null;
    return {
      ...base,
      kind: "map",
      spec: {
        country_column,
        value_column,
        ...(label_column !== undefined ? { label_column } : {}),
        ...(typeof rawUnit === "string" ? { unit: rawUnit } : {}),
      },
    };
  }

  if (kind === "table") {
    const rawSpec = candidate.spec;
    if (rawSpec === undefined || rawSpec === null) {
      return { ...base, kind: "table", spec: {} };
    }
    if (!isRecord(rawSpec)) return null;
    const url_column = optionalNonEmptyString(rawSpec, "url_column");
    const capture_column = optionalNonEmptyString(rawSpec, "capture_column");
    const site_column = optionalNonEmptyString(rawSpec, "site_column");
    if (url_column === null || capture_column === null || site_column === null) return null;
    return {
      ...base,
      kind: "table",
      spec: {
        ...(url_column !== undefined ? { url_column } : {}),
        ...(capture_column !== undefined ? { capture_column } : {}),
        ...(site_column !== undefined ? { site_column } : {}),
      },
    };
  }

  return null;
}

export function rowsToObjects(result: Pick<QueryResult, "columns" | "rows">): Record<string, Value>[] {
  return result.rows.map((row) => {
    const record: Record<string, Value> = {};
    for (let index = 0; index < result.columns.length; index++) {
      record[result.columns[index]] = row[index] ?? null;
    }
    return record;
  });
}

export function isHttpUrl(value: unknown): value is string {
  return typeof value === "string" && HTTP_URL_PATTERN.test(value.trim());
}

export function detectUrlColumn(columns: string[], rows: Value[][], explicit?: string): number | null {
  if (explicit) {
    const exact = columns.indexOf(explicit);
    if (exact >= 0) return exact;
    const lower = explicit.toLowerCase();
    const insensitive = columns.findIndex((column) => column.toLowerCase() === lower);
    if (insensitive >= 0) return insensitive;
  }

  for (let index = 0; index < columns.length; index++) {
    if (!URL_COLUMN_NAMES.has(columns[index].toLowerCase())) continue;
    if (rows.length === 0 || rows.some((row) => isHttpUrl(row[index]))) {
      return index;
    }
  }

  for (let index = 0; index < columns.length; index++) {
    let seen = 0;
    let urls = 0;
    for (const row of rows) {
      const cell = row[index];
      if (cell === null || cell === undefined || cell === "") continue;
      seen++;
      if (isHttpUrl(cell)) urls++;
    }
    if (seen > 0 && urls > 0 && urls * 2 >= seen) {
      return index;
    }
  }

  return null;
}

function sanitizeSpecValue(value: unknown, isRoot: boolean, inData: boolean): unknown {
  if (Array.isArray(value)) {
    return value.map((item) => sanitizeSpecValue(item, false, inData));
  }
  if (!isRecord(value)) return value;

  const out: Record<string, unknown> = {};
  for (const [key, nested] of Object.entries(value)) {
    if (key.toLowerCase() === "url") {
      throw new Error("Chart spec must not contain 'url' keys; data comes from the SQL query.");
    }
    if (isRoot && (key === "data" || key === "datasets")) {
      sanitizeSpecValue(nested, false, true);
      continue;
    }
    if (key === "data") {
      sanitizeSpecValue(nested, false, true);
      continue;
    }
    if (inData && key === "values") {
      continue;
    }
    out[key] = sanitizeSpecValue(nested, false, inData);
  }
  return out;
}

function mergeConfig(base: Record<string, unknown>, override: unknown): Record<string, unknown> {
  if (!isRecord(override)) return base;
  const merged: Record<string, unknown> = { ...base };
  for (const [key, value] of Object.entries(override)) {
    const existing = merged[key];
    if (isRecord(existing) && isRecord(value)) {
      merged[key] = mergeConfig(existing, value);
    } else {
      merged[key] = value;
    }
  }
  return merged;
}

const GREYS = {
  light: ["#8f8f96", "#6d6d74", "#4a4a50", "#121214"],
  dark: ["#70707a", "#92929b", "#b9b9c1", "#ececef"],
};

function greys(dark: boolean, series: number) {
  const [light, middle, strong, ink] = GREYS[dark ? "dark" : "light"];
  return [[ink], [light, ink], [light, strong, ink], [light, middle, strong, ink]][series - 1];
}

export function chartInk(dark: boolean) {
  return GREYS[dark ? "dark" : "light"][3];
}

function greySeries(spec: Record<string, unknown>, rows: Record<string, Value>[]): number | null {
  const views = [spec, ...(Array.isArray(spec.layer) ? spec.layer.filter(isRecord) : [])];
  const fields = views.flatMap(({ encoding }) =>
    isRecord(encoding)
      ? [encoding.color, encoding.fill, encoding.stroke].flatMap((channel) => (isRecord(channel) && typeof channel.field === "string" ? channel.field : []))
      : [],
  );
  const counts = fields.map((field) => (rows.some((row) => field in row) ? new Set(rows.map((row) => row[field])).size : Infinity));
  const most = Math.max(1, ...counts);
  return most <= GREYS.light.length ? most : null;
}

function themeConfig(dark: boolean, series: number | null): Record<string, unknown> {
  const foreground = dark ? "#f5f5f5" : "#121214";
  const muted = dark ? "#afafaf" : "#59595f";
  const grid = dark ? "#2e2e32" : "#dedee1";
  const ink = chartInk(dark);
  const ramp = [dark ? "#2a2a2e" : "#e4e4e7", ink];
  const category = series !== null
    ? greys(dark, series)
    : dark
    ? ["#60a5fa", "#34d399", "#fbbf24", "#f87171", "#a78bfa", "#22d3ee", "#f472b6", "#a3e635"]
    : ["#2563eb", "#059669", "#d97706", "#dc2626", "#7c3aed", "#0891b2", "#db2777", "#65a30d"];

  const sansFont = "'Inter Variable', 'Inter', 'IBM Plex Sans', 'Liberation Sans', sans-serif";
  const monoFont = "'JetBrains Mono', 'IBM Plex Mono', 'SF Mono', 'Noto Sans Mono', 'Liberation Mono', monospace";

  return {
    background: "transparent",
    view: { stroke: "transparent" },
    font: sansFont,
    axis: {
      labelColor: muted,
      titleColor: foreground,
      domainColor: grid,
      tickColor: grid,
      gridColor: grid,
      labelFont: monoFont,
      labelFontSize: 10.5,
      titleFont: sansFont,
      titleFontSize: 10.5,
      titleFontWeight: 500,
      titlePadding: 10,
    },
    axisX: {
      labelAngle: 0,
      labelLimit: 120,
      labelFont: sansFont,
      labelFontSize: 11,
    },
    rect: {
      cornerRadius: 1.5,
    },
    point: {
      shape: "square",
      filled: true,
    },
    scale: {
      bandPaddingInner: 0.3,
      rectBandPaddingInner: 0.12,
    },
    legend: {
      symbolType: "square",
      labelColor: muted,
      titleColor: foreground,
      labelFont: sansFont,
      labelFontSize: 11,
      titleFont: sansFont,
      titleFontSize: 10.5,
    },
    header: {
      labelColor: muted,
      titleColor: foreground,
    },
    title: {
      color: foreground,
      subtitleColor: muted,
    },
    mark: {
      color: ink,
      tooltip: true,
    },
    range: {
      category,
      ramp,
      heatmap: ramp,
    },
  };
}

function withoutFixedColours(view: Record<string, unknown>): Record<string, unknown> {
  const plain = { ...view };
  if (Array.isArray(view.layer)) plain.layer = view.layer.map((layer) => (isRecord(layer) ? withoutFixedColours(layer) : layer));
  if (isRecord(view.mark)) {
    if (view.mark.type === "text") return plain;
    const { color, fill, stroke, ...mark } = view.mark;
    plain.mark = mark;
  }
  if (isRecord(view.encoding)) {
    plain.encoding = Object.fromEntries(Object.entries(view.encoding).filter(([name, channel]) =>
      !(["color", "fill", "stroke"].includes(name) && isRecord(channel) && "value" in channel && !("condition" in channel))));
  }
  return plain;
}

function withOwnAxes(part: Record<string, unknown>): Record<string, unknown> {
  if (!isRecord(part.encoding)) return part;
  const encoding = Object.fromEntries(Object.entries(part.encoding).map(([name, channel]) => {
    if (!["x", "y"].includes(name) || !isRecord(channel)) return [name, channel];
    const { axis, ...rest } = channel;
    if (!isRecord(axis)) return [name, axis === null ? rest : channel];
    const { labels, ...kept } = axis;
    return [name, { ...rest, axis: labels === false ? kept : axis }];
  }));
  return { ...part, encoding };
}

export function chartParts(spec: Record<string, unknown>): Record<string, unknown>[] {
  const key = (["hconcat", "vconcat", "concat"] as const).find((name) => Array.isArray(spec[name]));
  if (key && !JSON.stringify(spec).includes('"params"')) {
    const { [key]: parts, resolve, spacing, columns, title, bounds, center, align, ...shared } = spec;
    return (parts as unknown[]).filter(isRecord).flatMap((part) => chartParts(withOwnAxes({ ...shared, ...part })));
  }
  return [withoutFixedColours(spec)];
}

export function buildVegaLiteSpec(
  spec: Record<string, unknown>,
  rows: Record<string, Value>[],
  dark: boolean,
): Record<string, unknown> {
  const sanitized = sanitizeSpecValue(spec, true, false) as Record<string, unknown>;
  const height =
    typeof sanitized.height === "number" && Number.isFinite(sanitized.height) && sanitized.height > 0
      ? sanitized.height
      : defaultChartHeight;

  return {
    ...sanitized,
    data: { values: rows },
    width: "container",
    height,
    background: "transparent",
    config: mergeConfig(themeConfig(dark, greySeries(sanitized, rows)), sanitized.config),
  };
}
