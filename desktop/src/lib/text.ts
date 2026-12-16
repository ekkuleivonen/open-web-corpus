import type { Amounts } from "@/lib/control";

const numberFormat = new Intl.NumberFormat("en");

export function formatNumber(value: number) {
  return numberFormat.format(value);
}

export function formatTime(millis: number) {
  const time = new Date(millis);
  const pad = (part: number) => String(part).padStart(2, "0");
  return `${time.getFullYear()}-${pad(time.getMonth() + 1)}-${pad(time.getDate())} ${pad(time.getHours())}:${pad(time.getMinutes())}`;
}

export function count(value: number, one: string, many = `${one}s`) {
  return `${formatNumber(value)} ${value === 1 ? one : many}`;
}

export function amount(field: keyof Amounts, n: number | null) {
  if (n == null) return "Unknown";
  if (field === "cpu_millicores") {
    const cores = n > 0 && n < 1 ? "<0.001" : formatNumber(n / 1000);
    return `${cores} ${n === 1000 ? "core" : "cores"}`;
  }
  const scale = Math.min(6, Math.max(0, Math.floor(Math.log2(n || 1) / 10)));
  return `${(n / 1024 ** scale).toLocaleString(undefined, { maximumFractionDigits: 1 })} ${["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"][scale]}`;
}
