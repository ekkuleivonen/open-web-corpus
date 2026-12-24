import * as Plot from "@observablehq/plot";
import type { ChartKind, ChartSpec, Period } from "@/features/agent/visual-spec";
import type { Value } from "@/lib/control";
import { formatNumber } from "@/lib/text";

export type ChartRow = Record<string, Value>;
export type DrawnChart = { node: Element; note: string | null; legend: { name: string; colour: string }[] };

type Draw = { spec: ChartSpec; rows: ChartRow[]; width: number; expanded: boolean };
type Group = { name: string; colour: string };

const INK = "var(--foreground)";
const GREYS = [INK, ...[72, 50, 29].map((share) => `color-mix(in srgb, ${INK} ${share}%, var(--card))`)];
const MOST_GROUPS = 4;
const MOST_ACROSS = 24;
const mostDown = (expanded: boolean) => (expanded ? 40 : 12);
const REST = "Other";
const EMPTY = 0.08;
const MONO = "var(--font-mono)";
const TIP = { fill: "var(--popover)", stroke: "var(--border)", fontSize: 11, textPadding: 7, pointerSize: 6, lineHeight: 1.35 };

const PERIODS: { name: Plot.LiteralTimeInterval; ms: number; says: string; is?: Period }[] = [
  { name: "second", ms: 1e3, says: "second" },
  { name: "5 seconds", ms: 5e3, says: "5 seconds" },
  { name: "15 seconds", ms: 15e3, says: "15 seconds" },
  { name: "minute", ms: 6e4, says: "minute", is: "minute" },
  { name: "2 minutes", ms: 12e4, says: "2 minutes" },
  { name: "5 minutes", ms: 3e5, says: "5 minutes" },
  { name: "15 minutes", ms: 9e5, says: "15 minutes" },
  { name: "30 minutes", ms: 18e5, says: "30 minutes" },
  { name: "hour", ms: 36e5, says: "hour", is: "hour" },
  { name: "3 hours", ms: 108e5, says: "3 hours" },
  { name: "6 hours", ms: 216e5, says: "6 hours" },
  { name: "day", ms: 864e5, says: "day", is: "day" },
  { name: "monday", ms: 6048e5, says: "week", is: "week" },
  { name: "month", ms: 26e8, says: "month", is: "month" },
  { name: "quarter", ms: 78e8, says: "quarter", is: "quarter" },
  { name: "year", ms: 315e8, says: "year", is: "year" },
  { name: "10 years", ms: 315e9, says: "10 years" },
];

function numberOf(value: Value | undefined): number | null {
  if (typeof value === "number") return Number.isFinite(value) ? value : null;
  if (typeof value !== "string" || value.trim() === "") return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function textOf(value: Value | undefined): string {
  return value === null || value === undefined || value === "" ? "None" : String(value);
}

function short(text: string, most: number): string {
  const plain = text.replace(/^https?:\/\//, "");
  const start = Math.ceil((most - 1) / 2);
  return plain.length > most ? `${plain.slice(0, start)}…${plain.slice(start + 1 - most)}` : plain;
}

function words(column: string): string {
  const plain = column.replaceAll("_", " ").trim();
  return plain.charAt(0).toUpperCase() + plain.slice(1);
}

function shown(value: number, unit?: string): string {
  const currency = unit !== undefined && /^\p{Sc}$/u.test(unit);
  const digits = currency && !Number.isInteger(value) ? 2 : 0;
  const text = value.toLocaleString("en", { minimumFractionDigits: digits, maximumFractionDigits: Math.abs(value) < 1 ? 3 : 2 });
  return currency ? `${unit}${text}` : unit ? `${text} ${unit}` : text;
}

function compact(value: number): string {
  return value.toLocaleString("en", { notation: "compact", maximumFractionDigits: 1 });
}

function need(spec: ChartSpec, name: keyof ChartSpec): string {
  const column = spec[name];
  if (!column) throw new Error(`This chart needs ${words(name).toLowerCase()}.`);
  return column;
}

export function tileAmount(highest: number, slots: number, whole: boolean): number {
  if (!(highest > 0) || !(slots >= 1)) return 1;
  const least = highest / slots;
  for (let scale = 10 ** Math.floor(Math.log10(least)); ; scale *= 10) {
    for (const step of [1, 2, 3, 4, 5, 6, 8]) {
      const amount = Number((step * scale).toPrecision(3));
      if (amount >= least * (1 - 1e-9) && (!whole || Number.isInteger(amount))) return amount;
    }
  }
}

function timesOf(rows: ChartRow[], column: string): (Date | null)[] {
  const parsed = rows.map((row) => {
    const value = row[column];
    const at = typeof value === "string" && /^\d{4}-\d\d/.test(value) ? Date.parse(value) : Number.NaN;
    return Number.isFinite(at) ? at : null;
  });
  const calendar = parsed.every((at) => at === null || at % 864e5 === 0);
  return parsed.map((at) => {
    if (at === null) return null;
    const date = new Date(at);
    return calendar ? new Date(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate()) : date;
  });
}

function groupsOf(rows: ChartRow[], split: string | undefined, amount: (row: ChartRow) => number) {
  if (!split) return { groups: [{ name: "", colour: INK }], groupOf: () => "" };
  const totals = new Map<string, number>();
  for (const row of rows) totals.set(textOf(row[split]), (totals.get(textOf(row[split])) ?? 0) + Math.abs(amount(row)));
  const names = [...totals].sort((a, b) => b[1] - a[1]).map(([name]) => name);
  const kept = names.length > MOST_GROUPS ? [...names.slice(0, MOST_GROUPS - 1), REST] : names;
  const colours = kept.length === 2 ? [INK, GREYS[2]] : GREYS;
  const groups: Group[] = kept.map((name, index) => ({ name, colour: colours[index] }));
  return { groups, groupOf: (row: ChartRow) => (kept.includes(textOf(row[split])) ? textOf(row[split]) : REST) };
}

type Stack<Key> = { key: Key; total: number; parts: Map<string, number> };
type Segment<Key> = { key: Key; group: string; from: number; to: number };

function segments<Key>(stacks: Stack<Key>[], groups: Group[], unit: number): Segment<Key>[] {
  return stacks.flatMap(({ key, parts }) => {
    let sum = 0;
    let reached = 0;
    return groups.flatMap(({ name }) => {
      const value = parts.get(name) ?? 0;
      if (!(value > 0)) return [];
      sum += value;
      const from = reached;
      reached = Math.max(from + 1, Math.round(sum / unit));
      return [{ key, group: name, from: from * unit, to: reached * unit }];
    });
  });
}

function told(stack: Stack<unknown>, groups: Group[], unit?: string): string {
  const lines = groups.length > 1
    ? groups.filter(({ name }) => stack.parts.has(name)).map(({ name }) => `${name}: ${shown(stack.parts.get(name) ?? 0)}`)
    : [];
  return [shown(stack.total, unit), ...lines].join("\n");
}

function tileStyle(pitch: number) {
  const gap = pitch <= 10 ? 3 : Math.max(4, Math.round(pitch * 0.28));
  const nudge = gap % 2 ? 0.5 : 0;
  return { gap, rx: 1.5, dx: nudge, dy: nudge };
}

function frame(width: number, height: number) {
  return { width, height, style: { background: "none", overflow: "visible", fontFamily: "var(--font-sans)", fontSize: "11px" } };
}

function bars({ spec, rows, width, expanded }: Draw): DrawnChart {
  const label = need(spec, "label_column");
  const value = need(spec, "value_column");
  const amountOf = (row: ChartRow) => numberOf(row[value]) ?? 0;
  const { groups, groupOf } = groupsOf(rows, spec.split_column, amountOf);
  const byLabel = new Map<string, Stack<string>>();
  let mixed = false;
  let previous: string | null = null;
  for (const row of rows) {
    const key = textOf(row[label]);
    if (key !== previous && byLabel.has(key)) mixed = true;
    previous = key;
    const stack = byLabel.get(key) ?? { key, total: 0, parts: new Map() };
    stack.total += amountOf(row);
    stack.parts.set(groupOf(row), (stack.parts.get(groupOf(row)) ?? 0) + amountOf(row));
    byLabel.set(key, stack);
  }
  const ordered = [...byLabel.values()];
  if (mixed) ordered.sort((a, b) => b.total - a.total);
  const stacks = ordered.slice(0, mostDown(expanded));
  if (stacks.some(({ parts }) => [...parts.values()].some((part) => part < 0))) throw new Error("Bars cannot show amounts below zero.");
  const highest = Math.max(0, ...stacks.map(({ total }) => total));
  const whole = stacks.every(({ parts }) => [...parts.values()].every(Number.isInteger));

  const left = Math.min(190, Math.max(...stacks.map(({ key }) => Math.min(28, key.length))) * 6.7 + 14);
  const right = Math.max(...stacks.map(({ total }) => shown(total).length)) * 6.8 + 14;
  const room = Math.max(60, width - left - right);
  const one = whole && highest <= Math.floor(room / 14);
  const pitch = one ? 14 : 10;
  const depth = one ? 1 : 3;
  const columns = one ? Math.max(1, highest) : Math.floor(room / pitch);
  const unit = one ? 1 : tileAmount(highest, columns * depth, whole);
  const thick = depth * pitch;
  const between = one ? 10 : 14;
  const end = columns * depth * unit;
  const tiles = { unit, multiple: depth, ...tileStyle(pitch) };
  const colour = new Map(groups.map((group) => [group.name, group.colour]));

  const node = Plot.plot({
    ...frame(width, stacks.length * thick + (stacks.length - 1) * between + 4),
    marginLeft: left, marginRight: width - left - columns * pitch, marginTop: 2, marginBottom: 2,
    x: { axis: null, domain: [0, end] },
    y: { type: "band", axis: null, domain: stacks.map(({ key }) => key), paddingOuter: 0, paddingInner: between / (thick + between), round: false },
    marks: [
      Plot.axisY({ label: null, tickSize: 0, tickPadding: 8, fontFamily: MONO, tickFormat: (key: string) => short(key, 28) }),
      Plot.waffleX(stacks, { ...tiles, y: "key", x1: 0, x2: end, fill: "currentColor", opacity: EMPTY }),
      Plot.waffleX(segments(stacks, groups, unit), { ...tiles, y: "key", x1: "from", x2: "to", fill: (part: Segment<string>) => colour.get(part.group) }),
      Plot.text(stacks, { y: "key", x: end, dx: 8, textAnchor: "start", fillOpacity: 0.65, text: (stack: Stack<string>) => shown(stack.total) }),
      Plot.tip(stacks, Plot.pointerY({ ...TIP, y: "key", x: (stack: Stack<string>) => Math.min(end, stack.total), anchor: "bottom", title: (stack: Stack<string>) => `${stack.key}\n${told(stack, groups, spec.unit)}` })),
    ],
  });
  const cut = byLabel.size > stacks.length ? ` · first ${stacks.length} of ${formatNumber(byLabel.size)}` : "";
  return { node, note: `Each tile = ${tileNote(unit, spec.unit)}${cut}`, legend: spec.split_column ? groups : [] };
}

function tileNote(amount: number, unit?: string): string {
  return shown(amount, amount === 1 && unit ? unit.replace(/([^s])s$/, "$1") : unit);
}

function choosePeriod(times: Date[], most: number, wanted: Period | undefined, already: boolean) {
  const at = [...new Set(times.map(Number))].sort((a, b) => a - b);
  const span = at[at.length - 1] - at[0];
  const closest = already ? Math.min(...at.slice(1).map((time, index) => time - at[index]), Number.POSITIVE_INFINITY) : 0;
  const least = PERIODS.findIndex((period) => period.is !== undefined && period.is === wanted);
  for (const [index, period] of PERIODS.entries()) {
    const last = index === PERIODS.length - 1;
    if (!last && (index < least || period.ms < Math.min(closest, 315e8) * 0.9 || span / period.ms > most)) continue;
    const every = Plot.timeInterval(period.name);
    const starts = every.range(every.floor(new Date(at[0])), every.offset(every.floor(new Date(at[at.length - 1]))));
    if (starts.length <= most || last) return { period, every, starts };
  }
  throw new Error("No period fits these times.");
}

const clockFormat = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
const secondFormat = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const dayFormat = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short" });
const dayYearFormat = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric" });
const monthFormat = new Intl.DateTimeFormat("en-GB", { month: "short" });
const monthYearFormat = new Intl.DateTimeFormat("en-GB", { month: "long", year: "numeric" });

function periodText(start: Date, ms: number): [string, string] {
  if (ms < 6e4) return [secondFormat.format(start), dayFormat.format(start)];
  if (ms < 864e5) return [clockFormat.format(start), dayFormat.format(start)];
  if (ms < 26e8) return [dayFormat.format(start), String(start.getFullYear())];
  if (ms < 315e8) return [monthFormat.format(start), String(start.getFullYear())];
  return [String(start.getFullYear()), ""];
}

function tickText(start: Date, index: number, ticks: readonly Date[], ms: number): string {
  const [first, second] = periodText(start, ms);
  return index === 0 || periodText(ticks[index - 1], ms)[1] !== second ? `${first}\n${second}` : first;
}

function periodTitle(start: Date, ms: number): string {
  if (ms < 864e5) return `${dayFormat.format(start)}, ${ms < 6e4 ? secondFormat.format(start) : clockFormat.format(start)}`;
  if (ms < 6048e5) return dayYearFormat.format(start);
  if (ms < 26e8) return `Week of ${dayYearFormat.format(start)}`;
  return ms < 315e8 ? monthYearFormat.format(start) : String(start.getFullYear());
}

function eachPeriod(says: string): string {
  return /^\d/.test(says) ? says : `1 ${says}`;
}

function countOverTime({ spec, rows, width, expanded }: Draw): DrawnChart {
  const times = timesOf(rows, need(spec, "time_column"));
  const amountOf = (row: ChartRow) => (spec.count_column ? (numberOf(row[spec.count_column]) ?? 0) : 1);
  const placed = rows.flatMap((row, index) => (times[index] ? [{ row, at: times[index] }] : []));
  if (placed.length === 0) throw new Error("There are no times to show.");
  if (placed.some(({ row }) => amountOf(row) < 0)) throw new Error("Counts cannot be below zero.");
  const { groups, groupOf } = groupsOf(placed.map(({ row }) => row), spec.split_column, amountOf);
  const room = width - 24;
  const { period, every, starts } = choosePeriod(placed.map(({ at }) => at), Math.floor(room / 10), spec.period, spec.count_column !== undefined);

  const byStart = new Map(starts.map((start) => [Number(start), { key: start, total: 0, parts: new Map() } as Stack<Date>]));
  for (const { row, at } of placed) {
    const stack = byStart.get(Number(every.floor(at)));
    if (!stack) continue;
    stack.total += amountOf(row);
    stack.parts.set(groupOf(row), (stack.parts.get(groupOf(row)) ?? 0) + amountOf(row));
  }
  const stacks = [...byStart.values()];
  const highest = Math.max(...stacks.map(({ total }) => total));
  const whole = stacks.every(({ total }) => Number.isInteger(total));
  const share = room / stacks.length;
  const depth = share >= 38 ? 3 : share >= 26 ? 2 : 1;
  const pitch = depth > 1 ? 10 : Math.min(18, Math.floor(share));
  const between = depth > 1 ? 8 : 0;
  const most = whole && highest <= 12 ? 12 : Math.floor((expanded ? 260 : 140) / pitch);
  const unit = tileAmount(highest, most * depth, whole);
  const high = Math.max(3, Math.ceil(highest / (unit * depth)));
  const thick = depth * pitch;
  const across = stacks.length * thick + (stacks.length - 1) * between;
  const end = high * depth * unit;
  const tiles = { unit, multiple: depth, ...tileStyle(pitch) };
  const colour = new Map(groups.map((group) => [group.name, group.colour]));
  const step = Math.max(1, Math.ceil(58 / (thick + between)));
  const ticks = starts.filter((_, index) => index % step === 0);
  const peak = stacks.find(({ total }) => total === highest);

  const node = Plot.plot({
    ...frame(width, high * pitch + 54),
    marginLeft: 8, marginRight: width - 8 - across, marginTop: 20, marginBottom: 34,
    x: { type: "band", axis: null, domain: starts, paddingOuter: 0, paddingInner: between / (thick + between), round: false },
    y: { axis: null, domain: [0, end] },
    marks: [
      Plot.text(ticks, {
        x: (start: Date) => start, frameAnchor: "bottom", dy: 10, lineAnchor: "top", fillOpacity: 0.65, textAnchor: "start", dx: -thick / 2,
        text: (start: Date, index: number) => tickText(start, index, ticks, period.ms),
      }),
      Plot.waffleY(stacks, { ...tiles, x: "key", y1: 0, y2: end, fill: "currentColor", opacity: EMPTY }),
      Plot.waffleY(segments(stacks, groups, unit), { ...tiles, x: "key", y1: "from", y2: "to", fill: (part: Segment<Date>) => colour.get(part.group) }),
      Plot.text(peak && highest > 0 ? [peak] : [], { x: "key", y: end, dy: -8, text: (stack: Stack<Date>) => shown(stack.total), fontWeight: 600 }),
      Plot.tip(stacks, Plot.pointerX({ ...TIP, x: "key", y: (stack: Stack<Date>) => Math.min(end, stack.total), title: (stack: Stack<Date>) => `${periodTitle(stack.key, period.ms)}\n${told(stack, groups, spec.unit)}` })),
    ],
  });
  return { node, note: `Each tile = ${tileNote(unit, spec.unit)} · each stack = ${eachPeriod(period.says)}`, legend: spec.split_column ? groups : [] };
}

type Point = { panel: string; at: Date; value: number };
type Piece = { panel: string; from: Point; to: Point; same: boolean };

function valueOverTime({ spec, rows, width, expanded }: Draw): DrawnChart {
  const value = need(spec, "value_column");
  const times = timesOf(rows, need(spec, "time_column"));
  const panels = new Map<string, Point[]>();
  rows.forEach((row, index) => {
    const at = times[index];
    const amount = numberOf(row[value]);
    if (!at || amount === null) return;
    const panel = spec.split_column ? textOf(row[spec.split_column]) : "";
    panels.set(panel, [...(panels.get(panel) ?? []), { panel, at, value: amount }]);
  });
  const names = [...panels.keys()].slice(0, expanded ? 6 : 4);
  if (names.length === 0) throw new Error("There are no values to show.");
  const points: Point[] = [];
  const pieces: Piece[] = [];
  const named: Point[] = [];
  for (const name of names) {
    const line = (panels.get(name) ?? []).sort((a, b) => Number(a.at) - Number(b.at));
    points.push(...line);
    const waits = line.slice(1).map((point, index) => Number(point.at) - Number(line[index].at)).sort((a, b) => a - b);
    const longest = 2.5 * (waits[Math.floor(waits.length / 2)] ?? 0);
    const changes = line.filter((point, index) => index === 0 || point.value !== line[index - 1].value);
    named.push(...(changes.length <= Math.max(2, width / 90) ? changes : [line[0], line[line.length - 1]]));
    line.slice(1).forEach((to, index) => {
      const from = line[index];
      if (Number(to.at) - Number(from.at) <= longest) pieces.push({ panel: name, from, to, same: from.value === to.value });
    });
  }
  const labels = new Set(named);
  const dated = points.every(({ at }) => at.getHours() + at.getMinutes() + at.getSeconds() === 0);
  const busy = points.length > width / 7;
  const side = names.length > 1 ? Math.min(210, Math.max(...names.map((name) => short(name, 26).length)) * 6.7 + 26) : 20;
  const tall = names.length > 1 ? (expanded ? 104 : 74) : expanded ? 340 : 190;
  const place = { fy: "panel", stroke: INK } as const;
  const link = { x1: (piece: Piece) => piece.from.at, x2: (piece: Piece) => piece.to.at, y1: (piece: Piece) => piece.from.value, y2: (piece: Piece) => piece.to.value };

  const node = Plot.plot({
    ...frame(width, names.length * tall + 56),
    marginLeft: side, marginRight: 44, marginTop: 24, marginBottom: 32,
    x: { type: "time", label: null, tickSize: 0, ticks: Math.max(4, Math.floor(width / 90)), tickFormat: (at: Date, index: number, all: Date[] = []) => tickText(at, index, all, Math.max(0, ...all.slice(1).map((tick, before) => Number(tick) - Number(all[before])))) },
    y: { axis: null, nice: true, zero: false, insetTop: names.length > 1 ? 20 : 4, insetBottom: 6 },
    fy: { axis: null, domain: names, padding: 0.12 },
    marks: [
      Plot.link(pieces.filter(({ same }) => !same), { ...place, ...link, strokeOpacity: 0.3, strokeWidth: 1.25 }),
      Plot.link(pieces.filter(({ same }) => same), { ...place, ...link, strokeWidth: 2 }),
      Plot.dot(points, { fy: "panel", x: "at", y: "value", symbol: "square", r: busy ? 1.6 : 3.4, fill: INK }),
      Plot.text(points.filter((point) => labels.has(point)), { fy: "panel", x: "at", y: "value", dy: -13, dx: -4, textAnchor: "start", fontWeight: 600, text: (point: Point) => shown(point.value, spec.unit) }),
      ...(names.length > 1 ? [
        Plot.frame({ anchor: "bottom", stroke: "currentColor", strokeOpacity: EMPTY }),
        Plot.text(names.map((name) => points.find((point) => point.panel === name) as Point), { fy: "panel", y: "value", frameAnchor: "left", dx: 8 - side, textAnchor: "start", fontFamily: MONO, text: (point: Point) => short(point.panel, 26) }),
      ] : []),
      Plot.tip(points, Plot.pointer({ ...TIP, fy: "panel", x: "at", y: "value", title: (point: Point) => `${point.panel ? `${point.panel}\n` : ""}${shown(point.value, spec.unit)}\n${dayYearFormat.format(point.at)}${dated ? "" : `, ${clockFormat.format(point.at)}`}` })),
    ],
  });
  const cut = panels.size > names.length ? `First ${names.length} of ${formatNumber(panels.size)}` : null;
  return { node, note: cut, legend: [] };
}

function grid({ spec, rows, width, expanded }: Draw): DrawnChart {
  const [x, y, value] = [need(spec, "x_column"), need(spec, "y_column"), need(spec, "value_column")];
  const everyRow = [...new Set(rows.map((row) => textOf(row[y])))];
  const down = everyRow.slice(0, mostDown(expanded));
  const left = Math.min(200, Math.max(...down.map((name) => short(name, 28).length)) * 6.7 + 14);
  const times = timesOf(rows, x).filter((at) => at !== null);
  const timed = times.length === rows.length ? choosePeriod(times, Math.max(1, Math.floor((width - left - 8) / 16)), undefined, true) : null;
  const cells = new Map<string, { x: string; y: string; value: number }>();
  for (const [index, row] of rows.entries()) {
    const amount = numberOf(row[value]);
    if (amount === null) continue;
    const column = timed ? timed.every.floor(times[index]).toISOString() : textOf(row[x]);
    const key = JSON.stringify([column, textOf(row[y])]);
    const cell = cells.get(key) ?? { x: column, y: textOf(row[y]), value: 0 };
    cell.value += amount;
    cells.set(key, cell);
  }
  const all = [...cells.values()];
  if (all.some((cell) => cell.value < 0)) throw new Error("A grid cannot show amounts below zero.");
  const everyColumn = timed ? timed.starts.map((start) => start.toISOString()) : [...new Set(all.map((cell) => cell.x))];
  const across = timed ? everyColumn : everyColumn.slice(0, MOST_ACROSS);
  const seen = all.filter((cell) => cell.value > 0 && across.includes(cell.x) && down.includes(cell.y));
  if (across.length === 0) throw new Error("There is nothing to show.");
  const values = seen.map((cell) => cell.value);
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const log = high / low > 50;
  const strength = (amount: number) => {
    const share = high === low ? 1 : log ? Math.log(amount / low) / Math.log(high / low) : (amount - low) / (high - low);
    return [0.24, 0.4, 0.58, 0.78, 1][Math.min(4, Math.floor(share * 5))];
  };
  const wide = Math.min(64, Math.max(16, Math.floor((width - left - 8) / across.length)));
  const tall = 28;
  const longest = Math.max(...across.map((name) => short(name, 18).length)) * 6.7;
  const turned = !timed && longest > wide - 4;
  const top = timed ? 36 : turned ? longest * 0.69 + 20 : 24;
  const named = timed ? timed.starts.filter((_, index) => index % Math.ceil(58 / wide) === 0) : [];
  const title = (column: string) => (timed ? periodTitle(new Date(column), timed.period.ms) : column);
  const pairs = down.flatMap((row) => across.map((column) => ({ x: column, y: row, value: cells.get(JSON.stringify([column, row]))?.value ?? 0 })));
  const place = { x: "x", y: "y" } as const;

  const node = Plot.plot({
    ...frame(width, top + down.length * tall + 4),
    marginLeft: left, marginRight: Math.max(8, width - left - wide * across.length), marginTop: top, marginBottom: 4,
    x: { type: "band", axis: null, domain: across, padding: 0, round: false },
    y: { type: "band", axis: null, domain: down, padding: 0, round: false },
    marks: [
      timed
        ? Plot.text(named, {
            x: (start: Date) => start.toISOString(), frameAnchor: "top", dx: 2 - wide / 2, dy: -32, lineAnchor: "top", textAnchor: "start", fillOpacity: 0.65,
            text: (start: Date, index: number) => tickText(start, index, named, timed.period.ms),
          })
        : Plot.axisX({ anchor: "top", label: null, tickSize: 0, tickPadding: 6, fontFamily: MONO, tickRotate: turned ? -40 : 0, textAnchor: turned ? "start" : "middle", tickFormat: (name: string) => short(name, 18) }),
      Plot.axisY({ label: null, tickSize: 0, tickPadding: 8, fontFamily: MONO, tickFormat: (name: string) => short(name, 28) }),
      Plot.cell(pairs, { ...place, inset: 1.5, rx: 2, fill: "currentColor", fillOpacity: (pair) => (pair.value > 0 ? strength(pair.value) : EMPTY) }),
      ...(wide >= 34 ? [Plot.text(seen, { ...place, text: (cell) => compact(cell.value), fill: (cell) => (strength(cell.value) > 0.5 ? "var(--card)" : "currentColor") })] : []),
      Plot.tip(pairs, Plot.pointer({ ...TIP, ...place, title: (pair) => `${pair.y} · ${title(pair.x)}\n${shown(pair.value, spec.unit)}` })),
    ],
  });
  const cut = everyColumn.length > across.length || everyRow.length > down.length ? ` · first ${across.length} by ${down.length}` : "";
  const range = values.length === 0 ? "Nothing found" : low === high ? shown(high, spec.unit) : `${shown(low)} to ${shown(high, spec.unit)}`;
  return { node, note: `${range}${timed ? ` · each column = ${eachPeriod(timed.period.says)}` : ""}${cut}`, legend: [] };
}

type DotScale = { type: "log" | "linear"; ticks: number[] | number; zero: number | null; at: (value: number) => number };

function dotScale(values: number[], count: number): DotScale {
  const above = values.filter((value) => value > 0);
  const [low, high] = [Math.min(...above), Math.max(...above)];
  if (Math.min(...values) < 0 || !(high / low > 100)) return { type: "linear", ticks: count, zero: null, at: (value) => value };
  const first = Math.ceil(Math.log10(low));
  const tens = Array.from({ length: Math.floor(Math.log10(high)) - first + 1 }, (_, index) => 10 ** (first + index));
  const zero = above.length < values.length ? 10 ** (Math.floor(Math.log10(low)) - 1) : null;
  return { type: "log", ticks: zero === null ? tens : [zero, ...tens], zero, at: (value) => (value === 0 && zero !== null ? zero : value) };
}

function dots({ spec, rows, width, expanded }: Draw): DrawnChart {
  const [x, y] = [need(spec, "x_column"), need(spec, "y_column")];
  const { groups, groupOf } = groupsOf(rows, spec.split_column, () => 1);
  const colour = new Map(groups.map((group) => [group.name, group.colour]));
  const points = rows.flatMap((row) => {
    const [across, up] = [numberOf(row[x]), numberOf(row[y])];
    return across === null || up === null ? [] : [{ x: across, y: up, group: groupOf(row), label: spec.label_column ? textOf(row[spec.label_column]) : "" }];
  });
  if (points.length === 0) throw new Error("There are no values to show.");
  const across = dotScale(points.map((point) => point.x), Math.floor(width / 100));
  const up = dotScale(points.map((point) => point.y), 5);
  const title = (column: string, { type }: DotScale) => `${words(column)}${type === "log" ? " (each step ×10)" : ""}`;
  const topmost = points.reduce((a, b) => (b.y > a.y ? b : a));
  const furthest = points.reduce((a, b) => (b.x > a.x ? b : a));
  const middle = (Math.min(...points.map((point) => point.x)) + furthest.x) / 2;
  const named = spec.label_column ? [...new Set([topmost, furthest])] : [];
  const onRight = (point: { x: number }) => (across.type === "log" ? point === furthest : point.x > middle);
  const axis = ({ type, ticks, zero }: DotScale) => ({ type, nice: type === "linear", ticks, tickFormat: (value: number) => compact(value === zero ? 0 : value) });
  const place = { x: (point: { x: number }) => across.at(point.x), y: (point: { y: number }) => up.at(point.y) };

  const node = Plot.plot({
    ...frame(width, expanded ? 440 : 290),
    marginLeft: 46, marginRight: 16, marginTop: 28, marginBottom: 42,
    x: { ...axis(across), label: title(x, across), labelArrow: "none", tickSize: 0, inset: 8 },
    y: { ...axis(up), label: title(y, up), labelArrow: "none", tickSize: 0, inset: 8 },
    marks: [
      Plot.gridX({ stroke: "currentColor", strokeOpacity: EMPTY, ticks: across.ticks }),
      Plot.gridY({ stroke: "currentColor", strokeOpacity: EMPTY, ticks: up.ticks }),
      Plot.dot(points, { ...place, symbol: "square", r: points.length > 400 ? 2.2 : 3.6, fill: (point) => colour.get(point.group), fillOpacity: 0.85 }),
      ...[true, false].map((right) => Plot.text(named.filter((point) => onRight(point) === right), { ...place, dx: right ? -9 : 9, textAnchor: right ? "end" : "start", text: (point) => short(point.label, 38), fillOpacity: 0.75 })),
      Plot.tip(points, Plot.pointer({ ...TIP, ...place, title: (point) => [point.label, point.group, `${words(x)}: ${shown(point.x)}`, `${words(y)}: ${shown(point.y)}`].filter(Boolean).join("\n") })),
    ],
  });
  return { node, note: null, legend: spec.split_column ? groups : [] };
}

const DRAW: Record<ChartKind, (chart: Draw) => DrawnChart> = {
  bars,
  count_over_time: countOverTime,
  value_over_time: valueOverTime,
  grid,
  dots,
};

export function drawChart(kind: ChartKind, chart: Draw): DrawnChart {
  if (chart.rows.length === 0) throw new Error("There is nothing to show.");
  return DRAW[kind](chart);
}
