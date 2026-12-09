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
