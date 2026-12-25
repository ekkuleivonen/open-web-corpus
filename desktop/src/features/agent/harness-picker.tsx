import { Check, ChevronDown } from "lucide-react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { HarnessInfo } from "@/features/agent/bridge";

export type HarnessBrand = "claude" | "codex" | "antigravity" | "pi" | "generic";

export function harnessBrand(harness: Pick<HarnessInfo, "id" | "displayName" | "isClaude">): HarnessBrand {
  if (harness.isClaude) return "claude";
  const text = `${harness.id} ${harness.displayName}`.toLowerCase();
  if (text.includes("claude")) return "claude";
  if (text.includes("codex") || text.includes("openai")) return "codex";
  if (text.includes("antigravity") || text.includes("gemini")) return "antigravity";
  if (harness.id === "pi") return "pi";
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
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="codex"
        className={className}
      >
        <path d="M10.4 3.9 Q12 3 13.6 3.9 L18.2 6.6 Q19.8 7.5 19.8 9.3 L19.8 14.7 Q19.8 16.5 18.2 17.4 L13.6 20.1 Q12 21 10.4 20.1 L5.8 17.4 Q4.2 16.5 4.2 14.7 L4.2 9.3 Q4.2 7.5 5.8 6.6 Z" />
        <path d="M12 8.2 15.3 10.1v3.8L12 15.8l-3.3-1.9v-3.8Z" />
      </svg>
    );
  }
  if (brand === "antigravity") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="antigravity"
        className={className}
      >
        <path d="M4.2 19.8 12 3.8l7.8 16" />
        <path d="M7.6 15.2c2.6-1.9 6.2-1.9 8.8 0" />
        <circle cx="12" cy="19.2" r="1.6" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  if (brand === "pi") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="pi"
        className={className}
      >
        <path d="M4 8.2C5 6.6 6.2 6 8 6h12" />
        <path d="M9.2 6c0 5-.6 8.8-2.7 12" />
        <path d="M15.5 6v9.2c0 1.9.9 2.8 2.3 2.8.7 0 1.3-.2 1.800-.6" />
      </svg>
    );
  }
  return <AgentIcon data-harness-icon="generic" aria-hidden="true" className={className} />;
}

export function HarnessPicker({
  harnesses,
  selected,
  disabled,
  locked = false,
  size = "xs",
  menuSide,
  align = "start",
  onSelect,
}: {
  harnesses: readonly HarnessInfo[];
  selected: HarnessInfo;
  disabled?: boolean;
  locked?: boolean;
  size?: "xs" | "sm";
  menuSide?: "top" | "bottom";
  align?: "start" | "end";
  onSelect: (id: string) => void;
}) {
  if (locked) {
    return (
      <span
        data-harness-locked="true"
        aria-label={`AI harness: ${selected.displayName}`}
        className="inline-flex h-6 items-center gap-1.5 px-1.5 text-xs text-muted-foreground"
      >
        <HarnessIcon harness={selected} className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="max-w-44 truncate">{selected.displayName}</span>
      </span>
    );
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          size={size}
          variant="ghost"
          disabled={disabled}
          aria-label="AI harness"
          className="gap-1.5 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
        >
          <HarnessIcon harness={selected} className="size-3.5 shrink-0 text-muted-foreground" />
          <span className="max-w-44 truncate">{selected.displayName}</span>
          <ChevronDown className="size-3 text-muted-foreground" aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align={align} side={menuSide} className="min-w-48">
        {harnesses.map((harness) => {
          const active = harness.id === selected.id;
          return (
            <DropdownMenuItem
              key={harness.id}
              onSelect={() => onSelect(harness.id)}
              className="flex items-center gap-2"
            >
              <HarnessIcon harness={harness} className="size-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">{harness.displayName}</span>
              {active && <Check className="size-3.5 shrink-0 text-foreground" aria-hidden="true" />}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
