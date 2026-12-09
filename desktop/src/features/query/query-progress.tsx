import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";

const PHRASES = [
  "Gathering peers",
  "Joining forces",
  "Asking around",
  "Splitting the work",
  "Comparing notes",
  "Leafing through captures",
  "Counting rows",
  "Herding packets",
  "Shaking hands",
  "Merging answers",
];

const COLUMNS = 6;
const ROWS = 3;
const PHRASE_SECONDS = 3.5;

const cells = Array.from({ length: COLUMNS * ROWS }, (_, index) => {
  const column = index % COLUMNS;
  const row = Math.floor(index / COLUMNS);
  const scatter = ((index * 7919) % 97) / 97;
  return { delay: column * 0.35 + row * 0.15 + scatter * 1.5, duration: 3 + scatter * 1.5 };
});

export function QueryProgress({ startedAt, onCancel }: { startedAt: number; onCancel: () => void }) {
  const [now, setNow] = useState(() => Date.now());
  const [firstPhrase] = useState(() => Math.floor(Math.random() * PHRASES.length));

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 100);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    const cancelOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", cancelOnEscape);
    return () => window.removeEventListener("keydown", cancelOnEscape);
  }, [onCancel]);

  const seconds = Math.max(0, (now - startedAt) / 1000);
  const step = Math.floor(seconds / PHRASE_SECONDS);
  const phrase = PHRASES[(firstPhrase + step) % PHRASES.length];
  const previous = step > 0 ? PHRASES[(firstPhrase + step - 1) % PHRASES.length] : null;

  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-6 p-8" role="status" aria-live="polite">
      <div
        aria-hidden
        className="grid gap-1.5"
        style={{ gridTemplateColumns: `repeat(${COLUMNS}, 10px)` }}
      >
        {cells.map((cell, index) => (
          <span
            key={index}
            className="size-2.5 rounded-[2px] bg-foreground animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite]"
            style={{ ["--cell-duration" as string]: `${cell.duration}s`, animationDelay: `${cell.delay}s` }}
          />
        ))}
      </div>
      <div className="flex flex-col items-center gap-1.5">
        <span className="relative h-5 w-56 overflow-hidden text-center font-mono text-xs leading-5 text-muted-foreground">
          {previous && (
            <span key={`out-${step}`} aria-hidden className="absolute inset-0 animate-[owc-roll-out_450ms_ease-in_forwards]">
              {previous}
            </span>
          )}
          <span key={`in-${step}`} className="absolute inset-0 animate-[owc-roll-in_450ms_ease-out_both]">
            {phrase}
          </span>
        </span>
        <span className="font-mono text-[11px] text-muted-foreground tabular-nums">{seconds.toFixed(1)} s</span>
      </div>
      <Button variant="ghost" size="xs" onClick={onCancel}>
        Cancel
        <span className="text-muted-foreground">esc</span>
      </Button>
    </div>
  );
}
