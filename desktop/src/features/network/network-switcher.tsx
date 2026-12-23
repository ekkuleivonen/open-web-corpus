import { ChevronsUpDown, Plus, Unplug } from "lucide-react";
import { openSoloOnboarding, setupIntent } from "@/app/session";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useStatus } from "@/features/peer/queries";
import { control } from "@/lib/control";
import { useChoices, useChangeConnection } from "./queries";

export function NetworkSwitcher() {
  const choices = useChoices().data;
  const status = useStatus().data;
  const change = useChangeConnection();
  const selected = choices?.selected;
  if (!selected) return null;
  const isSolo = Boolean(status?.peer?.solo);
  const isLocalSolo = isSolo && !selected.ssh;
  const label = isLocalSolo
    ? "Solo mode"
    : isSolo
      ? `${selected.ssh} (Solo)`
      : selected.ssh ?? "This computer";
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className="flex h-5 max-w-44 shrink-0 cursor-default items-center gap-1 rounded px-1.5 text-[11px] font-medium whitespace-nowrap text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground disabled:opacity-50"
          disabled={change.isPending}
          title={selected.data ? `${label} · ${selected.data}` : label}
        >
          <span className="truncate">{label}</span>
          <ChevronsUpDown className="size-3 shrink-0 opacity-70" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent side="top" align="end" className="max-w-sm min-w-52">
        {isLocalSolo && (
          <>
            <DropdownMenuItem onSelect={() => openSoloOnboarding("welcome")}>
              <Plus />
              Start or join a network…
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        )}
        {choices.saved.map(({ target }) => (
          <DropdownMenuItem
            key={JSON.stringify(target)}
            onSelect={() => change.mutate(() => control.selectConnection(target))}
          >
            <span className="wrap-anywhere">
              {target.ssh ?? (isLocalSolo ? "This computer (Solo)" : "This computer")}
              {target.data && ` · ${target.data}`}
            </span>
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        {!isLocalSolo && (
          <DropdownMenuItem
            onSelect={() => {
              setupIntent.set("join");
              change.mutate(() => control.selectConnection(null));
            }}
          >
            <Plus />
            Join or switch network…
          </DropdownMenuItem>
        )}
        <DropdownMenuItem
          onSelect={() => {
            setupIntent.set("welcome");
            change.mutate(() => control.selectConnection(null));
          }}
        >
          <Unplug />
          Disconnect
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
