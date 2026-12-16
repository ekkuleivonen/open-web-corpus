import { ChevronDown } from "lucide-react";
import type { ComponentProps } from "react";

export function Select(props: ComponentProps<"select">) {
  return (
    <span className="relative inline-flex max-w-full">
      <select {...props} className="h-7 max-w-full appearance-none rounded-[var(--control-radius)] border border-input bg-popover pr-7 pl-2 text-xs hover:bg-accent" />
      <ChevronDown aria-hidden className="pointer-events-none absolute top-1/2 right-2 size-3.5 -translate-y-1/2" />
    </span>
  );
}
