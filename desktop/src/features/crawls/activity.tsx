import { Fragment, type PointerEvent, useMemo, useRef, useState } from "react";
import { axisTime, intervalLabel } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import { count, formatNumber } from "@/lib/text";
import { litTiles, tileAmount } from "@/lib/tiles";
import type { activity } from "./captures";
import { PeerId } from "./display";

type Activity = ReturnType<typeof activity>;

const rows = 8;
const pitch = 7;

function Columns({ values, amount, selected, live, label }: {
  values: number[]; amount: number; selected: number; live: boolean; label: string;
}) {
  return (
    <svg className="block w-full" viewBox={`0 0 ${values.length * pitch - 2} ${rows * pitch - 2}`} role="img" aria-label={label}>
      {values.map((value, column) => {
        const lit = litTiles(value, amount, rows);
        return (
          <g key={column} data-lit={lit} className={column === selected ? "text-info-foreground" : "text-foreground"} fill="currentColor">
            {Array.from({ length: rows }, (_, row) => {
              const pulses = live && column === values.length - 1 && row === lit - 1;
              return <rect key={row} x={column * pitch} y={(rows - 1 - row) * pitch} width="5" height="5" rx="1"
                opacity={row < lit ? 0.85 : 0.08}
                className={pulses ? "animate-[owc-matrix-cell_2.4s_ease-in-out_infinite] motion-reduce:animate-none" : undefined} />;
            })}
          </g>
        );
      })}
    </svg>
  );
}

function Chart({ data, selected, select, label, live }: {
  data: Activity; selected: number; select: (index: number) => void; label: string; live: boolean;
}) {
  const [hidden, hide] = useState<string | null>(null);
  const range = useRef<HTMLInputElement>(null);
  const { buckets, first, width } = data;
  const series = [
    { name: "Captures", values: buckets.map((b) => b.captures) },
    { name: "Fetching peers", values: buckets.map((b) => b.peers.size) },
  ];
  const span = width * buckets.length;
  const axis = axisTime(first, span);
  const maxWidth = buckets.length * 12;
  function point(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    const index = Math.floor(buckets.length * (event.clientX - bounds.left) / bounds.width);
    select(Math.max(0, Math.min(index, buckets.length - 1)));
  }
  return (
    <div className="relative space-y-2 text-[11px] has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-offset-2">
      {series.map(({ name, values }) => {
        const peak = Math.max(1, ...values);
        const amount = tileAmount(peak, rows);
        return <Fragment key={name}>
          <button title={`${name === hidden ? "Show" : "Hide"} ${name.toLowerCase()}`} aria-pressed={name !== hidden}
            onClick={() => hide(name === hidden ? null : name)}
            className="flex w-full items-center gap-1.5 rounded py-0.5 hover:bg-accent aria-[pressed=false]:text-muted-foreground aria-[pressed=false]:line-through">
            {name} <span className="text-[10px] text-muted-foreground">1 tile = {formatNumber(amount)}</span>
            <strong className="ml-auto font-mono font-medium">{formatNumber(values[selected])}</strong>
          </button>
          {hidden !== name && (
            <div className="cursor-crosshair touch-pan-y" style={{ maxWidth }} onPointerMove={point}
              onPointerDown={(event) => { event.preventDefault(); range.current?.focus({ preventScroll: true }); point(event); }}>
              <Columns values={values} amount={amount} selected={selected} live={live} label={`${name}: 0 to ${formatNumber(peak)}`} />
            </div>
          )}
        </Fragment>;
      })}
      <div className="flex justify-between gap-1 text-[10px] text-muted-foreground" style={{ maxWidth }}>
        <span>{axis.format(first)}</span><span>{axis.format(first + span)}</span>
      </div>
      <input ref={range} className="sr-only" type="range" aria-label="Activity interval" aria-valuetext={label}
        min={0} max={buckets.length - 1} value={selected} onChange={(event) => select(Number(event.target.value))} />
    </div>
  );
}

export function CrawlActivity({ data, fleet, live = false }: { data: Activity; fleet: string; live?: boolean }) {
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
      {buckets.length > 1 && <Chart data={data} selected={selected} select={setIntervalIndex} live={live} label={`${time.title}, ${counts}`} />}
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
