import type { Value } from "@/lib/control";

const FORMULA_START = /^[=+\-@\t\r]/;

function csvField(value: Value) {
  if (value === null) return "";
  if (typeof value !== "string") return String(value);
  const text = FORMULA_START.test(value) ? `'${value}` : value;
  return /[",\n\r']/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

function tsvField(value: Value) {
  return value === null ? "" : String(value).replace(/[\t\n\r]/g, " ");
}

export function tsvRow(values: Value[]) {
  return values.map(tsvField).join("\t");
}

export function toTsv(columns: string[], rows: Value[][]) {
  return [columns, ...rows].map(tsvRow).join("\n");
}

export function toCsv(columns: string[], rows: Value[][]) {
  return [columns, ...rows].map((row) => row.map(csvField).join(",")).join("\n");
}
