import { Check, ChevronDown, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { HarnessInfo } from "@/features/agent/bridge";

export type HarnessBrand = "claude" | "codex" | "antigravity" | "generic";

export function harnessBrand(harness: Pick<HarnessInfo, "id" | "displayName" | "isClaude">): HarnessBrand {
  if (harness.isClaude) return "claude";
  const text = `${harness.id} ${harness.displayName}`.toLowerCase();
  if (text.includes("claude")) return "claude";
  if (text.includes("codex") || text.includes("openai")) return "codex";
  if (text.includes("antigravity") || text.includes("gemini")) return "antigravity";
  return "generic";
}

export function HarnessIcon({
  harness,
  className = "size-3.5 shrink-0",
}: {
  harness: Pick<HarnessInfo, "id" | "displayName" | "isClaude">;
  className?: string;
}) {
  const brand = harnessBrand(harness);
  if (brand === "claude") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="currentColor"
        aria-hidden="true"
        data-harness-icon="claude"
        className={className}
      >
        <path d="M12 2.2l1.55 6.2 5.4-3.35-3.35 5.4L21.8 12l-6.2 1.55 3.35 5.4-5.4-3.35L12 21.8l-1.55-6.2-5.4 3.35 3.35-5.4L2.2 12l6.2-1.55-3.35-5.4 5.4 3.35L12 2.2z" />
      </svg>
    );
  }
  if (brand === "codex") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="codex"
        className={className}
      >
        <path d="M12 3.2a4.4 4.4 0 0 1 3.8 2.2l2.9 5a4.4 4.4 0 0 1 0 4.4l-2.9 5a4.4 4.4 0 0 1-7.6 0l-2.9-5a4.4 4.4 0 0 1 0-4.4l2.9-5A4.4 4.4 0 0 1 12 3.2Z" />
        <path d="M9.4 9.5 12 8l2.6 1.5v3L12 14l-2.6-1.5v-3Z" />
        <path d="M12 3.2V8m4.8 2.8-2.2 1.2m0 3 2.2 1.2M12 14v6.8m-4.8-4.6 2.2-1.2m0-3-2.2-1.2" />
      </svg>
    );
  }
  if (brand === "antigravity") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="antigravity"
        className={className}
      >
        <path d="M5.5 18.5 12 5.5l6.5 13" />
        <path d="M8.5 14.2c2.2-1.6 4.8-1.6 7 0" />
        <circle cx="12" cy="18" r="1.4" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  return <Sparkles data-harness-icon="generic" aria-hidden="true" className={className} />;
}

export function HarnessPicker({
  harnesses,
  selected,
  disabled,
  onSelect,
}: {
  harnesses: readonly HarnessInfo[];
  selected: HarnessInfo;
  disabled?: boolean;
  onSelect: (id: string) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={disabled}
          aria-label="AI harness"
          className="h-7 gap-1.5 px-2 text-xs font-normal"
        >
          <HarnessIcon harness={selected} className="size-3.5 shrink-0 text-muted-foreground" />
          <span className="max-w-44 truncate">
            {selected.needsDownload ? `${selected.displayName} (download)` : selected.displayName}
          </span>
          <ChevronDown className="size-3 text-muted-foreground" aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="min-w-48">
        {harnesses.map((harness) => {
          const active = harness.id === selected.id;
          return (
            <DropdownMenuItem
              key={harness.id}
              onSelect={() => onSelect(harness.id)}
              className="flex items-center gap-2"
            >
              <HarnessIcon harness={harness} className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">
                {harness.needsDownload ? `${harness.displayName} (one-time download)` : harness.displayName}
              </span>
              {active && <Check className="size-3.5 shrink-0 text-foreground" aria-hidden="true" />}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
