import type { Amounts, PeerReport as Report } from "@/lib/control";
import { amount, formatNumber } from "@/lib/text";
import world from "./world.json";

export const resources = ["cpu_millicores", "memory_bytes", "disk_bytes"] as const;
export type Resource = keyof Amounts;
export type Metric = Resource | "peers";
export const names = { peers: "Peers", cpu_millicores: "CPU", memory_bytes: "Memory", disk_bytes: "Storage offered" };
const countries = world as unknown as Record<string, [continent: string, tiles: number[]]>;
const regions = new Intl.DisplayNames("en-GB", { type: "region" });
export const unknown = "Unknown";

export function placeName(place: string) {
  return !place ? "Whole network" : place.length === 2 ? regions.of(place) ?? place : place;
}

export function unavailableReason(report: Report): string | null {
  if (report.renders_pages !== false) return null;
  switch (report.lock_reason) {
    case "wrongClock":
      return "Wrong clock";
    case "noInternet":
      return "No internet";
    case "removedFromNetwork":
      return "Removed from the network";
    case "sandboxBlocked":
    case "browserBroken":
      return "Cannot render pages";
    default:
      return "Reason unknown";
  }
}

export function byPlace(reports: Report[], continents: boolean) {
  const result = new Map<string, Report[]>();
  for (const report of reports) {
    const country = report.contribution.ip_country ?? unknown;
    const place = continents ? countries[country]?.[0] ?? unknown : country;
    const group = result.get(place) ?? [];
    group.push(report);
    result.set(place, group);
  }
  return result;
}

const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);

export function readings(reports: Report[], metric: Metric) {
  const values = reports.flatMap(({ contribution }) => {
    if (metric === "peers") return 1;
    return contribution[metric] ?? [];
  });
  return { total: values.length ? sum(values) : null, values };
}

export function display(metric: Metric, value: number | null) {
  if (value === null) return unknown;
  return metric === "peers" ? formatNumber(value) : amount(metric, value);
}

export function median(values: number[]) {
  if (!values.length) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

export function usage(reports: Report[]) {
  const cpu = reports.flatMap(({ usage }) => usage.cpu ?? []);
  const memory = reports.flatMap(({ usage }) => usage.memory ?? []);
  const time = sum(cpu.map((c) => c.cpu_ms)) * 1000;
  const contributed = sum(cpu.map((c) => c.contributed_millicore_ms));
  return {
    cpu: {
      durations: cpu.map((c) => c.elapsed_ms),
      used: cpu.length ? sum(cpu.map((c) => 1000 * c.cpu_ms / c.elapsed_ms)) : null,
      contributed: cpu.length ? sum(cpu.map((c) => c.contributed_millicore_ms / c.elapsed_ms)) : null,
      fraction: contributed ? time / contributed : null,
    },
    memory: {
      durations: memory.map((m) => m.elapsed_ms),
      used: memory.length ? sum(memory.map((m) => m.resident_bytes)) : null,
      contributed: memory.length ? sum(memory.map((m) => m.contributed_bytes)) : null,
    },
    stored: reports.length ? sum(reports.map(({ usage }) => usage.stored_bytes)) : null,
  };
}

const ranges = {
  cpu_millicores: [1, 2, 4, 8, 16],
  memory_bytes: [1, 4, 8, 16, 32],
  disk_bytes: [10, 50, 100, 500, 1000],
};

export function distribution(reports: Report[], resource: Resource, connected: string) {
  const { total, values } = readings(reports, resource);
  const scale = resource === "cpu_millicores" ? 1000 : 2 ** 30;
  const limits = ranges[resource];
  const rows = ["0", `>0 to <${limits[0]}`, ...limits.map((n, i) => limits[i + 1] ? `${n} to <${limits[i + 1]}` : `${n}+`)]
    .map((label) => ({ label, count: 0, contributed: 0, connected: false }));
  for (const report of reports) {
    const value = report.contribution[resource];
    if (value === null) continue;
    const row = rows[value === 0 ? 0 : 1 + limits.filter((n) => value >= n * scale).length];
    row.count++;
    row.contributed += value;
    if (report.peer_id === connected) row.connected = true;
  }
  let half = 0;
  let contributed = 0;
  for (const value of [...values].sort((a, b) => b - a)) {
    if (!total || contributed >= total / 2) break;
    contributed += value;
    half++;
  }
  return { rows, total, known: values.length, half, contributed };
}
