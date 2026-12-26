import type { Amounts, FetchMemory } from "@/lib/control";

const numberFormat = new Intl.NumberFormat("en");

export function formatNumber(value: number) {
  return numberFormat.format(value);
}

export function count(value: number, one: string, many = `${one}s`) {
  return `${formatNumber(value)} ${value === 1 ? one : many}`;
}

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function amount(field: keyof Amounts, n: number | null) {
  if (n == null) return "Unknown";
  if (field === "cpu_millicores") {
    const cores = n > 0 && n < 1 ? "<0.001" : formatNumber(n >= 10_000 ? Math.round(n / 100) / 10 : n / 1000);
    return `${cores} ${n === 1000 ? "core" : "cores"}`;
  }
  const scale = Math.min(6, Math.max(0, Math.floor(Math.log2(n || 1) / 10)));
  return `${(n / 1024 ** scale).toLocaleString(undefined, { maximumFractionDigits: 1 })} ${["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"][scale]}`;
}

export function fetchMemoryText(memory: FetchMemory) {
  const state = memory.enough ? "Enough memory" : "Waiting for memory";
  const mib = (bytes: number) => formatNumber(Math.floor(bytes / 2 ** 20));
  return `${state} (${mib(memory.neededBytes)} MiB needed, ${mib(memory.availableBytes)} MiB offered)`;
}

export function elapsed(ms: number) {
  return ms < 1000 ? `${Math.max(1, Math.round(ms))} ms` : `${(ms / 1000).toFixed(1)} s`;
}

export function networkLabel(name: string, id: string) {
  return name === id.slice(0, 12) ? "Unnamed network" : name;
}

export function coverageWarnings(coverage: string): string | null {
  const warnings = coverage.match(/A file for \S+ is damaged\. Some pages may be missing\. Unreadable text is NULL\.|\d+ computers? (?:is|are) still handing over [^.]+\.|Some computers (?:that keep this site didn’t answer|are still moving data)[^.]*\./g);
  return warnings ? [...new Set(warnings)].join(" ") : null;
}
