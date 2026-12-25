import { useQuery } from "@tanstack/react-query";
import { Check, ChevronDown } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { agentBridge, type HarnessInfo, type ModelInfo } from "@/features/agent/bridge";
import type { SelectedModel } from "@/features/agent/state";

export type HarnessBrand = "claude" | "codex" | "antigravity" | "pi" | "generic";

const BRAND_COLORS = {
  claude: "light-dark(#c15f3c, #d97757)",
  codex: "light-dark(#4f5bd5, #8b9cff)",
  pi: "light-dark(#0f8a6d, #4fd1ae)",
};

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
  const gradientId = useId();
  if (brand === "claude") {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="currentColor"
        aria-hidden="true"
        data-harness-icon="claude"
        style={{ color: BRAND_COLORS.claude }}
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
        style={{ color: BRAND_COLORS.codex }}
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
        stroke={`url(#${gradientId})`}
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        data-harness-icon="antigravity"
        className={className}
      >
        <defs>
          <linearGradient id={gradientId} gradientUnits="userSpaceOnUse" x1="4" y1="20" x2="20" y2="20">
            <stop offset="0" stopColor="#4285f4" />
            <stop offset="0.4" stopColor="#34a853" />
            <stop offset="0.65" stopColor="#fbbc04" />
            <stop offset="1" stopColor="#ea4335" />
          </linearGradient>
        </defs>
        <path d="M4.2 19.8 12 3.8l7.8 16" />
        <path d="M7.6 15.2c2.6-1.9 6.2-1.9 8.8 0" />
        <circle cx="12" cy="19.2" r="1.6" fill="#4285f4" stroke="none" />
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
        style={{ color: BRAND_COLORS.pi }}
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

const LEVEL_NAMES: Record<string, string> = { xhigh: "Extra high" };

function levelName(level: string): string {
  return LEVEL_NAMES[level] ?? level.charAt(0).toUpperCase() + level.slice(1);
}

function Column({ label, className, children }: { label: string; className: string; children: ReactNode }) {
  return (
    <div role="group" aria-label={label} className={`flex max-h-[17rem] min-w-0 flex-col p-1 not-first:border-l ${className}`}>
      <div aria-hidden="true" className="shrink-0 px-2 pt-1.5 pb-1 text-[11px] text-muted-foreground">
        {label}
      </div>
      <div className="min-h-0 overflow-y-auto">{children}</div>
    </div>
  );
}

function Choice({
  icon,
  name,
  tag,
  chosen,
  onChoose,
}: {
  icon?: ReactNode;
  name: string;
  tag?: string;
  chosen: boolean;
  onChoose: () => void;
}) {
  return (
    <DropdownMenuItem
      aria-current={chosen}
      onSelect={(event) => {
        event.preventDefault();
        onChoose();
      }}
      className="h-7 py-0 text-xs"
    >
      {icon}
      <span className="min-w-0 flex-1 truncate" title={name}>
        {name}
      </span>
      {tag && <span className="shrink-0 text-[11px] text-muted-foreground">{tag}</span>}
      {chosen && <Check className="size-3.5 shrink-0 text-foreground" aria-hidden="true" />}
    </DropdownMenuItem>
  );
}

export function HarnessPicker({
  harnesses,
  selected,
  model,
  locked = false,
  onSelectHarness,
  onSelectModel,
}: {
  harnesses: readonly HarnessInfo[];
  selected: HarnessInfo;
  model: SelectedModel;
  locked?: boolean;
  onSelectHarness: (id: string) => void;
  onSelectModel: (model: SelectedModel) => void;
}) {
  const [open, setOpen] = useState(false);
  const query = useQuery({
    queryKey: ["agent", "models", selected.id],
    queryFn: () => agentBridge.models(selected.id),
    enabled: open,
    networkMode: "always",
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: Number.POSITIVE_INFINITY,
    retry: false,
  });
  const models = query.data ?? [];
  const defaultModel = models.find((item) => item.isDefault) ?? null;
  const current = model.model === null ? defaultModel : (models.find((item) => item.id === model.model) ?? null);
  const label = model.modelName ?? defaultModel?.name ?? selected.displayName;
  const level = model.level ? levelName(model.level) : null;

  const chooseModel = (next: ModelInfo | null) =>
    onSelectModel({
      model: next && !next.isDefault ? next.id : null,
      modelName: next && !next.isDefault ? next.name : null,
      level: model.level && next?.levels.includes(model.level) ? model.level : null,
    });

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          aria-label={["AI harness and model:", selected.displayName, label, level].filter(Boolean).join(" ")}
          title={selected.displayName}
          data-harness-picker={selected.id}
          className="gap-1.5 px-2 text-xs font-normal text-foreground"
        >
          <HarnessIcon harness={selected} />
          <span className="max-w-44 truncate">{label}</span>
          {level && <span className="text-muted-foreground">{level}</span>}
          <ChevronDown className="size-3 text-muted-foreground" aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        side="top"
        className="flex max-w-[calc(100vw-2rem)] overflow-hidden rounded-lg p-0"
      >
        {!locked && (
          <Column label="AI harness" className="w-36 shrink-0">
            {harnesses.map((harness) => (
              <Choice
                key={harness.id}
                icon={<HarnessIcon harness={harness} />}
                name={harness.displayName}
                chosen={harness.id === selected.id}
                onChoose={() => onSelectHarness(harness.id)}
              />
            ))}
          </Column>
        )}
        <Column label={locked ? `${selected.displayName} models` : "Model"} className="w-56">
          {query.isFetching ? (
            <div role="status" className="flex h-7 items-center gap-2 px-2 text-xs text-muted-foreground">
              <LoadingTiles />
              Loading…
            </div>
          ) : (
            <>
              {!defaultModel && (
                <Choice name="Default" chosen={model.model === null} onChoose={() => chooseModel(null)} />
              )}
              {models.map((item) => (
                <Choice
                  key={item.id}
                  name={item.name}
                  tag={item.isDefault ? "Default" : undefined}
                  chosen={item === current}
                  onChoose={() => chooseModel(item)}
                />
              ))}
              {query.isError && (
                <>
                  <p role="alert" className="px-2 py-1.5 text-[11px] text-muted-foreground wrap-anywhere">
                    Couldn’t load the models. {query.error instanceof Error ? query.error.message : String(query.error)}
                  </p>
                  <Choice name="Try again" chosen={false} onChoose={() => void query.refetch()} />
                </>
              )}
            </>
          )}
        </Column>
        {current && current.levels.length > 0 && !query.isFetching && (
          <Column label="Reasoning" className="w-32 shrink-0">
            <Choice
              name="Default"
              chosen={model.level === null}
              onChoose={() => onSelectModel({ ...model, level: null })}
            />
            {current.levels.map((item) => (
              <Choice
                key={item}
                name={levelName(item)}
                chosen={item === model.level}
                onChoose={() => onSelectModel({ ...model, level: item })}
              />
            ))}
          </Column>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
