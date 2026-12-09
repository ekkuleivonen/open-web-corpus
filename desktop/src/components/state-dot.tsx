import { cn } from "cn";

export type Tone = "success" | "warning" | "info" | "error" | "idle";

const toneClass: Record<Tone, string> = {
  success: "bg-success",
  warning: "bg-warning",
  info: "bg-info",
  error: "bg-destructive",
  idle: "bg-muted-foreground/50",
};

export function StateDot({ tone, className }: { tone: Tone; className?: string }) {
  return <span className={cn("inline-block size-1.5 shrink-0 rounded-full", toneClass[tone], className)} />;
}

export function StateLabel({ tone, children }: { tone: Tone; children: string }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      <StateDot tone={tone} />
      {children}
    </span>
  );
}

export function Progress({ value, total }: { value: number; total: number }) {
  const share = total === 0 ? 0 : Math.min(1, value / total);
  return (
    <span className="inline-block h-1 w-20 overflow-hidden rounded-full bg-muted-foreground/20 align-middle">
      <span className="block h-full rounded-full bg-current opacity-70" style={{ width: `${share * 100}%` }} />
    </span>
  );
}
