import type { ReactNode } from "react";

export function Kbd({ children }: { children: ReactNode }) {
  return (
    <kbd className="type-telemetry ml-0.5 rounded border border-current/20 bg-current/8 px-1 py-px text-[10px] font-medium tracking-[0.02em] opacity-85">
      {children}
    </kbd>
  );
}
