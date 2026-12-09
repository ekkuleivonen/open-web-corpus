import { type KeyboardEvent, useRef } from "react";
import { cn } from "cn";

type SegmentedProps<T extends string> = {
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
  label: string;
};

export function Segmented<T extends string>({ value, options, onChange, label }: SegmentedProps<T>) {
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const current = options.findIndex((option) => option.value === value);

  function move(event: KeyboardEvent) {
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const next = (current + step + options.length) % options.length;
    onChange(options[next].value);
    buttons.current[next]?.focus();
  }

  return (
    <div role="radiogroup" aria-label={label} onKeyDown={move} className="flex rounded-[var(--control-radius)] border bg-muted p-0.5">
      {options.map((option, index) => (
        <button
          key={option.value}
          ref={(button) => {
            buttons.current[index] = button;
          }}
          type="button"
          role="radio"
          aria-checked={value === option.value}
          tabIndex={value === option.value ? 0 : -1}
          onClick={() => onChange(option.value)}
          className={cn(
            "h-6 flex-1 rounded-[calc(var(--control-radius)-2px)] px-2.5 text-xs text-muted-foreground",
            value === option.value && "bg-popover text-foreground shadow-xs/5 dark:bg-input/64",
          )}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
