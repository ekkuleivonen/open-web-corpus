import { ChevronDown } from "lucide-react";
import type { ComponentProps } from "react";

export function Select(props: ComponentProps<"select">) {
  return (
    <span className="relative inline-flex max-w-full">
      <select
        {...props}
        className="h-7 max-w-full appearance-none rounded-[var(--control-radius)] border border-transparent sunk  pr-7 pl-2.5 text-xs text-foreground outline-none transition-colors hover:bg-accent focus-visible:inset-ring-1 focus-visible:inset-ring-ring/75"
      />
      <ChevronDown
        aria-hidden
        className="pointer-events-none absolute top-1/2 right-2 size-3.5 -translate-y-1/2 text-muted-foreground"
      />
    </span>
  );
}
