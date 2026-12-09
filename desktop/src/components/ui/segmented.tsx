import { cn } from "cn";

type SegmentedProps<T extends string> = {
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
  label: string;
};

export function Segmented<T extends string>({ value, options, onChange, label }: SegmentedProps<T>) {
  return (
    <div role="radiogroup" aria-label={label} className="flex rounded-[var(--control-radius)] border bg-muted p-0.5">
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={value === option.value}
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
