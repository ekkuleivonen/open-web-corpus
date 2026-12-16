import { Fragment, type PointerEvent, useMemo, useRef, useState } from "react";
import { axisTime, intervalLabel } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import { count, formatNumber } from "@/lib/text";
import type { activity } from "./captures";
import { PeerId } from "./display";

type Activity = ReturnType<typeof activity>;

function Chart({ data, selected, select, label }: {
  data: Activity; selected: number; select: (index: number) => void; label: string;
}) {
  const [hidden, hide] = useState<string | null>(null);
  const range = useRef<HTMLInputElement>(null);
  const { buckets, first, width } = data;
  const series = [
    { name: "Captures", values: buckets.map((b) => b.captures), colour: "text-info-foreground" },
    { name: "Fetching peers", values: buckets.map((b) => b.peers.size), colour: "text-success-foreground" },
  ];
  const x = (i: number) => 100 * (i + 0.5) / buckets.length;
  const span = width * buckets.length;
  const axis = axisTime(first, span);
  function point(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    const index = Math.floor(buckets.length * (event.clientX - bounds.left) / bounds.width);
    select(Math.max(0, Math.min(index, buckets.length - 1)));
  }
  return (
    <div className="relative grid grid-cols-[max-content_minmax(0,1fr)] items-center gap-x-2 gap-y-2 text-[11px] has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-offset-2">
      {series.map(({ name, values, colour }) => {
        const peak = Math.max(1, ...values);
        const top = peak === 1 ? 1 : Math.ceil(peak / 2) * 2;
        const ticks = top === 1 ? [1, 0] : [top, top / 2, 0];
        const y = (value: number) => 100 * (1 - value / top);
        return <Fragment key={name}>
          <button title={`${name === hidden ? "Show" : "Hide"} ${name.toLowerCase()}`} aria-pressed={name !== hidden}
            onClick={() => hide(name === hidden ? null : name)}
            className="col-span-2 flex items-center gap-1.5 rounded py-0.5 hover:bg-accent aria-[pressed=false]:text-muted-foreground aria-[pressed=false]:line-through">
            <span aria-hidden className={`h-0.5 w-4 bg-current ${colour}`} />
            {name} <strong className="ml-auto font-mono font-medium">{formatNumber(values[selected])}</strong>
          </button>
          {hidden !== name && <>
            <div className="-my-1 flex flex-col justify-between self-stretch text-right text-[10px] leading-none text-muted-foreground" aria-hidden>
              {ticks.map((value) => <span key={value}>{formatNumber(value)}</span>)}
            </div>
            <div className="h-14 cursor-crosshair touch-pan-y" onPointerMove={point}
              onPointerDown={(event) => { event.preventDefault(); range.current?.focus({ preventScroll: true }); point(event); }}>
              <svg className="size-full overflow-visible" role="img" aria-label={`${name}: 0 to ${formatNumber(top)}`}>
                {ticks.map((value) => <line key={value} x2="100%" y1={`${y(value)}%`} y2={`${y(value)}%`} className="stroke-border" />)}
                <line x1={`${x(selected)}%`} x2={`${x(selected)}%`} y2="100%" className="stroke-muted-foreground" strokeDasharray="2 2" />
                <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="overflow-visible">
                  <polyline className={colour} stroke="currentColor" fill="none" strokeWidth="1.6" strokeLinejoin="round"
                    vectorEffect="non-scaling-stroke" points={values.map((v, i) => `${x(i)},${y(v)}`).join(" ")} />
                </svg>
                <circle className={`${colour} stroke-panel`} cx={`${x(selected)}%`} cy={`${y(values[selected])}%`} r="3.5" fill="currentColor" strokeWidth="1.5" />
              </svg>
            </div>
          </>}
        </Fragment>;
      })}
      <div className="col-start-2 flex justify-between gap-1 text-[10px] text-muted-foreground">
        <span>{axis.format(first)}</span><span>{axis.format(first + span)}</span>
      </div>
      <input ref={range} className="sr-only" type="range" aria-label="Activity interval" aria-valuetext={label}
        min={0} max={buckets.length - 1} value={selected} onChange={(event) => select(Number(event.target.value))} />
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
      <div className="flex flex-col gap-0.5 rounded-md bg-accent px-2 py-1.5 text-[11px] tabular-nums">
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
      {peers.length > 8 && <div className="flex flex-wrap gap-2">
        <Button size="xs" variant="outline" disabled={!offset} onClick={() => setPage(offset / 8 - 1)}>Previous peers</Button>
        <Button size="xs" variant="outline" disabled={offset + 8 >= peers.length} onClick={() => setPage(offset / 8 + 1)}>Next peers</Button>
      </div>}
    </>
  );
}
