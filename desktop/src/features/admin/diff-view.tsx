import { cn } from "cn";
import type { DiffLine } from "@/lib/diff";

export function DiffView({ lines }: { lines: DiffLine[] }) {
  return (
    <pre className="overflow-auto rounded-[var(--control-radius)] border bg-muted font-mono text-[11px] leading-5 select-text">
      {lines.map((line, index) => (
        <div
          key={index}
          className={cn(
            "px-2 whitespace-pre",
            line.kind === "added" && "bg-success/12 text-success-foreground",
            line.kind === "removed" && "bg-destructive/12 text-destructive-foreground",
          )}
        >
          {line.kind === "added" ? "+ " : line.kind === "removed" ? "- " : "  "}
          {line.text || " "}
        </div>
      ))}
    </pre>
  );
}
