import { axisTime, intervalLabel } from "@/components/timestamp";
import { count, formatNumber } from "@/lib/text";
import { litTiles, tileAmount } from "@/lib/tiles";
import { type Activity, intervals } from "./captures";

const rows = 8;
const pitch = 7;
const reading: Activity = { first: 0, width: 1, buckets: Array(intervals).fill(0), total: 0, peers: [] };

export function CapturesGraph({ data = reading, live }: { data?: Activity; live: boolean }) {
  const { buckets, first, width } = data;
  if (buckets.length < 2) return null;
  const peak = Math.max(1, ...buckets);
  const amount = tileAmount(peak, rows);
  const span = width * buckets.length;
  const axis = axisTime(first, span);
  return (
    <div className="space-y-1" style={{ maxWidth: buckets.length * 12 }}>
      <svg className="block w-full text-foreground" fill="currentColor" role="img" aria-label={`Captures: 0 to ${formatNumber(peak)}`}
        viewBox={`0 0 ${buckets.length * pitch - 2} ${rows * pitch - 2}`}>
        {buckets.map((captures, column) => {
          const lit = litTiles(captures, amount, rows);
          return (
            <g key={column} data-lit={lit}>
              {data !== reading && <title>{`${intervalLabel(first + column * width, width).text} · ${count(captures, "capture")}`}</title>}
              <rect x={column * pitch} width={pitch} height={rows * pitch} fill="transparent" />
              {Array.from({ length: rows }, (_, row) => {
                const pulses = live && column === buckets.length - 1 && row === lit - 1;
                return <rect key={row} x={column * pitch} y={(rows - 1 - row) * pitch} width="5" height="5" rx="1"
                  opacity={row < lit ? 0.85 : 0.08}
                  className={pulses ? "animate-[owc-matrix-cell_2.4s_ease-in-out_infinite] motion-reduce:animate-none" : undefined} />;
              })}
            </g>
          );
        })}
      </svg>
      <div className="flex h-4 justify-between gap-1 text-[10px] text-muted-foreground">
        {data !== reading && <><span>{axis.format(first)}</span><span>{axis.format(first + span)}</span></>}
      </div>
    </div>
  );
}
