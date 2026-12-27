import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";

const COLUMNS = 6;
const ROWS = 3;

const cells = Array.from({ length: COLUMNS * ROWS }, (_, index) => {
  const column = index % COLUMNS;
  const row = Math.floor(index / COLUMNS);
  const scatter = ((index * 7919) % 97) / 97;
  return { delay: column * 0.35 + row * 0.15 + scatter * 1.5, duration: 3 + scatter * 1.5 };
});

const COMPACT_CELLS = [
  { delay: -0.15, duration: 2.4 },
  { delay: -1.1, duration: 2.8 },
  { delay: -1.65, duration: 2.6 },
  { delay: -0.7, duration: 2.2 },
];

export function LoadingTiles({ className }: { className?: string }) {
  return (
    <span
      aria-hidden="true"
      data-loading-tiles="true"
      className={`inline-grid size-3 shrink-0 grid-cols-2 gap-[2px] ${className ?? ""}`}
    >
      {COMPACT_CELLS.map((cell, index) => (
        <span
          key={index}
          className="size-[5px] rounded-[1.5px] bg-foreground animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-40"
          style={{ ["--cell-duration" as string]: `${cell.duration}s`, animationDelay: `${cell.delay}s` }}
        />
      ))}
    </span>
  );
}

export function LoadingProgress({
  startedAt,
  label,
  detail,
  onCancel,
  handleEscape = true,
}: {
  startedAt: number;
  label: string;
  detail?: string;
  onCancel: () => void;
  handleEscape?: boolean;
}) {
  const box = useRef<HTMLDivElement | null>(null);
  const cancel = useEffectEvent(onCancel);

  useEffect(() => {
    if (!handleEscape) return;
    const cancelOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || document.querySelector('[role="dialog"], [data-locked-page]')) return;
      if (box.current?.closest('[hidden], [inert], [aria-hidden="true"]')) return;
      cancel();
    };
    window.addEventListener("keydown", cancelOnEscape);
    return () => window.removeEventListener("keydown", cancelOnEscape);
  }, [handleEscape]);

  return (
    <div ref={box} className="flex flex-1 flex-col items-center justify-center gap-6 p-8 [@media(max-height:699px)]:gap-3 [@media(max-height:699px)]:p-2">
      <div aria-hidden className="grid gap-1.5" style={{ gridTemplateColumns: `repeat(${COLUMNS}, 10px)` }}>
        {cells.map((cell, index) => (
          <span
            key={index}
            className="size-2.5 rounded-[2px] bg-foreground animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-30"
            style={{ ["--cell-duration" as string]: `${cell.duration}s`, animationDelay: `${cell.delay}s` }}
          />
        ))}
      </div>
      <div className="flex flex-col items-center gap-1.5 text-center">
        <span role="status" aria-live="polite" className="text-xs text-muted-foreground">
          {label}
        </span>
        {detail && (
          <span className="max-w-lg font-mono text-[11px] text-muted-foreground/80 wrap-anywhere select-text">
            {detail}
          </span>
        )}
        <Elapsed since={startedAt} />
      </div>
      <Button type="button" variant="ghost" size="xs" aria-label="Cancel" onClick={onCancel}>
        Cancel
        <Kbd>esc</Kbd>
      </Button>
    </div>
  );
}

function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 100);
    return () => window.clearInterval(timer);
  }, []);

  return (
    <span aria-hidden className="font-mono text-[11px] text-muted-foreground tabular-nums">
      {(Math.max(0, now - since) / 1000).toFixed(1)} s
    </span>
  );
}
