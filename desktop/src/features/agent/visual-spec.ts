import type { QueryResult, Value } from "@/lib/control";

const CHART_KINDS = ["bars", "count_over_time", "value_over_time", "grid", "dots"] as const;
const PERIODS = ["minute", "hour", "day", "week", "month", "quarter", "year"] as const;

export type ChartKind = (typeof CHART_KINDS)[number];
export type Period = (typeof PERIODS)[number];

export type ChartSpec = {
  label_column?: string;
  value_column?: string;
  time_column?: string;
  count_column?: string;
  split_column?: string;
  x_column?: string;
  y_column?: string;
  unit?: string;
  period?: Period;
};

export type MapVisualSpec = {
  country_column: string;
  value_column: string;
  label_column?: string;
  unit?: string;
};

export type TableVisualSpec = {
  url_column?: string;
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
      complete?: boolean;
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
  | (VisualBase & { kind: ChartKind; spec: ChartSpec })
  | (VisualBase & { kind: "map"; spec: MapVisualSpec })
  | (VisualBase & { kind: "table"; spec: TableVisualSpec });

export type VisualKind = VisualDefinition["kind"];

const CHART_FIELDS = ["label_column", "value_column", "time_column", "count_column", "split_column", "x_column", "y_column", "unit"] as const;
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

function isChartKind(kind: unknown): kind is ChartKind {
  return CHART_KINDS.some((name) => name === kind);
}

export function isChart(visual: VisualDefinition): visual is Extract<VisualDefinition, { kind: ChartKind }> {
  return isChartKind(visual.kind);
}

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
      ...(typeof value.complete === "boolean" ? { complete: value.complete } : {}),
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

  if (isChartKind(kind)) {
    const rawSpec = candidate.spec;
    if (!isRecord(rawSpec)) return null;
    const spec: ChartSpec = {};
    for (const field of CHART_FIELDS) {
      const value = optionalNonEmptyString(rawSpec, field);
      if (value === null) return null;
      if (value !== undefined) spec[field] = value;
    }
    const period = PERIODS.find((name) => name === rawSpec.period);
    return { ...base, kind, spec: period ? { ...spec, period } : spec };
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
    if (url_column === null) return null;
    return { ...base, kind: "table", spec: url_column !== undefined ? { url_column } : {} };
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
