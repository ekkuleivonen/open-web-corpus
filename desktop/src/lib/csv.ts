import type { Value } from "@/lib/control";

function field(value: Value, separator: string) {
  const text = value === null ? "" : String(value);
  if (separator === "\t") return text.replace(/[\t\n\r]/g, " ");
  return /[",\n\r]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

export function toDelimited(columns: string[], rows: Value[][], separator: "," | "\t") {
  return [columns, ...rows].map((row) => row.map((value) => field(value, separator)).join(separator)).join("\n");
}
