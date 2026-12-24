import type { View } from "vega";
import { formatNumber } from "@/lib/text";
import { tilePath } from "@/lib/tiles";

type Axis = "x" | "y";
type Measure = { axis: Axis; title: string };
type Bar = { x: number; y: number; width: number; height: number; fill: string };
type Mark = SVGPathElement & { __data__?: Partial<Bar> };
type Scale = { (value: number): number; domain: () => number[]; type?: string };
type Run = { from: number; to: number };

const svgNamespace = "http://www.w3.org/2000/svg";
const smallestPitch = 7;
const countPitch = 10;
const widestCountPitch = 18;
const mostCounts = 24;

export const defaultChartHeight = 240;

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

function isMeasure(channel: Record<string, unknown>) {
  if (channel.bin) return false;
  const scale = record(channel.scale).type;
  return (channel.type === "quantitative" || (channel.type === undefined && channel.aggregate !== undefined))
    && (scale === undefined || scale === "linear");
}

export function barMeasure(spec: Record<string, unknown>): Measure | null {
  const mark = typeof spec.mark === "string" ? spec.mark : record(spec.mark).type;
  const encoding = record(spec.encoding);
  if (mark !== "bar" || spec.params || ["row", "column", "facet", "x2", "y2"].some((name) => name in encoding)) return null;
  const axes = (["x", "y"] as const).filter((axis) => isMeasure(record(encoding[axis])));
  if (axes.length !== 1) return null;
  const channel = record(encoding[axes[0]]);
  const title = [record(channel.axis).title, channel.title, channel.field].find((name) => typeof name === "string" && name);
  return { axis: axes[0], title: String(title ?? "count") };
}

function amountPerTile(highest: number, length: number) {
  const smallest = (highest * smallestPitch) / length;
  const scale = 10 ** Math.floor(Math.log10(smallest));
  const step = [1, 2, 2.5, 5, 10].find((candidate) => candidate * scale >= smallest * (1 - 1e-9)) ?? 10;
  return Number((step * scale).toPrecision(3));
}

function element(tag: "g" | "path", attributes: Record<string, string>) {
  const node = document.createElementNS(svgNamespace, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  return node;
}

function readBars(marks: Mark[]): Bar[] | null {
  const bars = marks.map(({ __data__: item }) => item);
  const complete = bars.every((bar) => bar && [bar.x, bar.y, bar.width, bar.height].every(Number.isFinite) && typeof bar.fill === "string");
  return complete && bars.length ? (bars as Bar[]) : null;
}

export function drawTiles(view: View, container: Element, measure: Measure, ink: string): string | null {
  const group = container.querySelector<SVGGElement>(".mark-rect.role-mark");
  container.querySelector("[data-chart-tiles]")?.remove();
  const covered = [...container.querySelectorAll(".mark-rect.role-mark, .role-axis-grid")];
  for (const part of covered) part.removeAttribute("style");
  if (!group || container.querySelectorAll(".mark-rect.role-mark").length !== 1) return null;
  const marks = [...group.children] as Mark[];
  const bars = readBars(marks);
  const upright = measure.axis === "y";
  const scale = view.scale(measure.axis) as Scale;
  const [low, high] = scale.domain();
  const zero = scale(0);
  const direction = upright ? -1 : 1;
  const length = (scale(high) - scale(low)) * direction;
  if (!bars || low > 0 || high < 0 || !(length > 0)) return null;

  const perUnit = length / (high - low);
  const ends = bars.map((bar) => {
    const start = (upright ? zero - bar.y - bar.height : bar.x - zero) / perUnit;
    return { start, end: start + (upright ? bar.height : bar.width) / perUnit };
  });
  const whole = ends.every(({ start, end }) => [start, end].every((value) => Math.abs(value - Math.round(value)) < 1e-6));
  const countable = whole && perUnit >= smallestPitch && perUnit <= widestCountPitch;
  const amount = countable ? 1 : amountPerTile(high - low, length);
  const pitch = amount * perUnit;
  const thickness = Math.min(...bars.map((bar) => (upright ? bar.width : bar.height)));
  const size = Math.min(pitch > countPitch ? pitch * 0.7 : Math.min(7, pitch - 2), thickness);
  if (size < 4) return null;
  const across = size + Math.min(3, pitch - size);
  const depth = Math.max(1, Math.min(4, Math.floor(thickness / across)));

  const tiles = (position: number, breadth: number, { from, to }: Run) => {
    const edge = position + (breadth - depth * across + across - size) / 2;
    let path = "";
    for (let index = from; index < to; index++) {
      const middle = zero + direction * (index + 0.5) * pitch;
      for (let row = 0; row < depth; row++) {
        path += upright
          ? tilePath(edge + row * across, middle - size / 2, size)
          : tilePath(middle - size / 2, edge + row * across, size);
      }
    }
    return path;
  };

  const layer = element("g", { "data-chart-tiles": String(amount), "aria-hidden": "true" });
  const lanes = new Map<string, number[]>();
  bars.forEach((bar, index) => {
    const lane = (upright ? bar.x : bar.y).toFixed(2);
    lanes.set(lane, [...(lanes.get(lane) ?? []), index]);
  });
  const slots = { from: Math.ceil(low / amount - 1e-9), to: Math.floor(high / amount + 1e-9) };
  for (const members of lanes.values()) {
    const first = bars[members[0]];
    const position = upright ? first.x : first.y;
    const breadth = upright ? first.width : first.height;
    layer.append(element("path", { d: tiles(position, breadth, slots), fill: ink, opacity: "0.08", "pointer-events": "none" }));
    for (const positive of [true, false]) {
      let reached = 0;
      const outward = members
        .filter((index) => ends[index].end > ends[index].start && (ends[index].end > 1e-9) === positive)
        .sort((a, b) => Math.abs(ends[a].start + ends[a].end) - Math.abs(ends[b].start + ends[b].end));
      for (const index of outward) {
        const distances = [ends[index].start, ends[index].end].map((value) => Math.round(Math.abs(value) / amount));
        const near = Math.max(reached, Math.min(...distances));
        reached = Math.max(near + 1, ...distances);
        const run = positive ? { from: near, to: reached } : { from: -reached, to: -near };
        const lit = element("path", { d: tiles(position, breadth, run), fill: bars[index].fill, "data-lit": String(reached - near) });
        Object.assign(lit, { __data__: marks[index].__data__ });
        layer.append(lit);
      }
    }
  }
  group.after(layer);
  for (const part of covered) part.setAttribute("style", "opacity:0;pointer-events:none");
  const line = upright ? "row" : "column";
  const linesPerUnit = 1 / amount;
  return whole && amount < 1 && Number.isInteger(linesPerUnit)
    ? `${linesPerUnit} ${line}s of tiles = 1 (${measure.title})`
    : `Each ${line} of tiles = ${amount >= 1 ? formatNumber(amount) : amount} (${measure.title})`;
}

export async function fitCounts(view: View, spec: Record<string, unknown>, measure: Measure) {
  if (measure.axis !== "y" || spec.height !== defaultChartHeight) return;
  const [low, high] = (view.scale("y") as Scale).domain();
  if (low === 0 && Number.isInteger(high) && high > 0 && high <= mostCounts) await view.height(high * countPitch).runAsync();
}
