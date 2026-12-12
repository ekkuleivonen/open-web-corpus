import { useEffect, useEffectEvent, useState } from "react";
import { Button } from "@/components/ui/button";

const COLUMNS = 6;
const ROWS = 3;

const cells = Array.from({ length: COLUMNS * ROWS }, (_, index) => {
  const column = index % COLUMNS;
  const row = Math.floor(index / COLUMNS);
  const scatter = ((index * 7919) % 97) / 97;
  return { delay: column * 0.35 + row * 0.15 + scatter * 1.5, duration: 3 + scatter * 1.5 };
});

export function QueryProgress({ startedAt, onCancel }: { startedAt: number; onCancel: () => void }) {
  const cancel = useEffectEvent(onCancel);

  useEffect(() => {
    const cancelOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || document.querySelector('[role="dialog"]')) return;
      cancel();
    };
    window.addEventListener("keydown", cancelOnEscape);
    return () => window.removeEventListener("keydown", cancelOnEscape);
  }, []);

  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-6 p-8">
      <span role="status" className="sr-only">
        Running query
      </span>
      <div aria-hidden className="grid gap-1.5" style={{ gridTemplateColumns: `repeat(${COLUMNS}, 10px)` }}>
        {cells.map((cell, index) => (
          <span
            key={index}
            className="size-2.5 rounded-[2px] bg-foreground animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite] motion-reduce:animate-none motion-reduce:opacity-30"
            style={{ ["--cell-duration" as string]: `${cell.duration}s`, animationDelay: `${cell.delay}s` }}
          />
        ))}
      </div>
      <div aria-hidden className="flex flex-col items-center gap-1.5">
        <span className="text-xs text-muted-foreground">Running query…</span>
        <Elapsed since={startedAt} />
      </div>
      <Button variant="ghost" size="xs" onClick={onCancel}>
        Cancel
        <span className="text-muted-foreground">esc</span>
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

  return <span className="font-mono text-[11px] text-muted-foreground tabular-nums">{(Math.max(0, now - since) / 1000).toFixed(1)} s</span>;
}
