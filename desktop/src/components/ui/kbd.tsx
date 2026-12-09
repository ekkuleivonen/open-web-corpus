import type { ReactNode } from "react";

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="ml-0.5 font-sans text-[11px] font-normal opacity-55">{children}</kbd>;
}
