import type { ReactNode } from "react";

export function Tag({ children }: { children: ReactNode }) {
  return (
    <span className="rounded-[4px] border bg-foreground/4 px-1.5 py-px font-sans text-[10px] font-medium text-muted-foreground">
      {children}
    </span>
  );
}
