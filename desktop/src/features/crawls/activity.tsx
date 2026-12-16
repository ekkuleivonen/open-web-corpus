import { useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { count, formatNumber } from "@/lib/text";
import type { activity } from "./captures";
import { axisTime, intervalLabel } from "@/components/timestamp";
import { PeerId } from "./display";

type Activity = ReturnType<typeof activity>;

function Chart({ data, selected, select, label }: {
  data: Activity; selected: number; select: (index: number) => void; label: string;
}) {
  const [hidden, hide] = useState<string | null>(null);
  const { buckets, first, width } = data;
  const series = [
    { name: "Captures", values: buckets.map((b) => b.captures), colour: "text-info-foreground", dash: undefined },
    { name: "Fetching peers", values: buckets.map((b) => b.peers.size), colour: "text-success-foreground", dash: "5 4" },
  ];
  const visible = series.filter((line) => line.name !== hidden);
  const peak = Math.max(...visible.flatMap((line) => line.values));
  const step = Math.ceil(peak / 4);
  const top = Math.ceil(peak / step) * step;
  const ticks = Array.from({ length: top / step + 1 }, (_, i) => top - i * step);
  const x = (i: number) => 100 * (i + 0.5) / buckets.length;
  const y = (value: number) => 100 * (1 - value / top);
  const span = width * buckets.length;
  const axis = axisTime(first, span);
  return (
    <div className="space-y-2 text-[11px] tabular-nums">
      <div className="-mx-1 flex flex-wrap justify-between gap-1">
        {series.map(({ name, values, colour, dash }) => (
          <button key={name} title={`${name === hidden ? "Show" : "Hide"} ${name.toLowerCase()}`} aria-pressed={name !== hidden} onClick={() => hide(name === hidden ? null : name)}
            className="flex items-center gap-1 rounded px-1 py-0.5 hover:bg-muted aria-[pressed=false]:text-muted-foreground aria-[pressed=false]:line-through">
            <svg width="16" height="4" className={colour} aria-hidden="true">
              <path d="M0 2 H16" stroke="currentColor" strokeWidth="2" strokeDasharray={dash} />
            </svg>
            {name} <strong className="font-semibold">{formatNumber(values[selected])}</strong>
          </button>
        ))}
      </div>
      <div className="grid grid-cols-[auto_1fr] gap-x-2 pt-2 text-[10px] text-muted-foreground">
        <div className="flex flex-col justify-between text-right leading-none -my-1.5">
          {ticks.map((value) => <span key={value}>{formatNumber(value)}</span>)}
        </div>
        <div className="relative h-28 cursor-crosshair has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-ring"
          onPointerMove={(event) => {
            const bounds = event.currentTarget.getBoundingClientRect();
            const index = Math.floor(buckets.length * (event.clientX - bounds.left) / bounds.width);
            select(Math.max(0, Math.min(index, buckets.length - 1)));
          }}>
          <svg className="size-full overflow-visible" aria-hidden="true">
            {ticks.map((value) => <line key={value} x2="100%" y1={`${y(value)}%`} y2={`${y(value)}%`} className="stroke-border" />)}
            <line x1={`${x(selected)}%`} x2={`${x(selected)}%`} y2="100%" stroke="currentColor" strokeDasharray="2 3" />
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="overflow-visible">
              {visible.map(({ name, values, colour, dash }) => (
                <polyline key={name} className={colour} stroke="currentColor" fill="none" strokeWidth="2" strokeLinejoin="round"
                  vectorEffect="non-scaling-stroke" strokeDasharray={dash} points={values.map((v, i) => `${x(i)},${y(v)}`).join(" ")} />
              ))}
            </svg>
            {visible.map(({ name, values, colour, dash }) => (
              <circle key={name} className={`${colour} stroke-panel`} cx={`${x(selected)}%`} cy={`${y(values[selected])}%`}
                r={dash ? 3 : 5} fill="currentColor" strokeWidth="1.5" />
            ))}
          </svg>
          <input className="absolute inset-0 size-full cursor-crosshair opacity-0" type="range" aria-label="Activity interval" aria-valuetext={label}
            min={0} max={buckets.length - 1} value={selected} onChange={(event) => select(Number(event.target.value))} />
        </div>
        <div className="col-start-2 mt-2 flex justify-between gap-1">
          <span>{axis.format(first)}</span><span className="text-right">{axis.format(first + span)}</span>
        </div>
      </div>
    </div>
  );
}

export function CrawlActivity({ data, fleet }: { data: Activity; fleet: string }) {
  const [interval, setIntervalIndex] = useState<number | null>(null);
  const { buckets, total, first, width } = data;
  const selected = Math.min(interval ?? buckets.length - 1, buckets.length - 1);
  const bucket = buckets[selected];
  const time = intervalLabel(first + selected * width, width);
  const counts = `${count(bucket.captures, "capture")} · ${count(bucket.peers.size, "fetching peer")}`;
  const peers = useMemo(() => [...total.peers.values()].sort((a, b) => b.captures - a.captures || a.peer.localeCompare(b.peer)), [total]);
  const [page, setPage] = useState(0);
  const offset = Math.min(page, Math.floor((peers.length - 1) / 8)) * 8;
  return (
    <>
      {buckets.length > 1 && <Chart data={data} selected={selected} select={setIntervalIndex} label={`${time.title}, ${counts}`} />}
      <div className="flex flex-wrap justify-between gap-x-2 rounded-md bg-muted px-2 py-1.5 text-[11px] tabular-nums">
        <span className="font-medium" title={time.title}>{time.text}</span><span>{counts}</span>
      </div>
      <div className="flex flex-wrap items-baseline justify-between gap-x-2 pt-1">
        <h4 className="text-xs font-medium">Participation</h4>
        <span className="text-[11px] text-muted-foreground">{count(peers.length, "peer")} · {count(total.captures, "capture")}</span>
      </div>
      <table className="w-full text-right text-[11px] tabular-nums">
        <thead className="text-muted-foreground"><tr><th className="text-left font-normal">Peer</th><th className="font-normal">Interval</th><th className="font-normal">Whole crawl</th></tr></thead>
        <tbody>
          {peers.slice(offset, offset + 8).map((row) => (
            <tr key={row.peer} className="border-t">
              <td className="py-1 text-left"><PeerId peer={row.peer} yours={row.fleet === fleet} /></td>
              <td>{formatNumber(bucket.peers.get(row.peer)?.captures ?? 0)}</td>
              <td>{formatNumber(row.captures)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {peers.length > 8 && <div className="flex flex-wrap gap-1">
        <Button size="xs" variant="outline" disabled={!offset} onClick={() => setPage(offset / 8 - 1)}>Previous peers</Button>
        <Button size="xs" variant="outline" disabled={offset + 8 >= peers.length} onClick={() => setPage(offset / 8 + 1)}>Next peers</Button>
      </div>}
    </>
  );
}
