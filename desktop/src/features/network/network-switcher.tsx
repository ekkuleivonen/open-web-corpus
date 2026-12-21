import { ChevronDown, Unplug } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { control } from "@/lib/control";
import { useChoices, useChangeConnection } from "./queries";

export function NetworkSwitcher({ compact = false }: { compact?: boolean } = {}) {
  const choices = useChoices().data;
  const change = useChangeConnection();
  const selected = choices?.selected;
  if (!selected) return null;
  const label = selected.ssh ?? "This computer";
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        {compact ? (
          <Button
            variant="ghost"
            size="sm"
            className="h-7 max-w-44 gap-1 px-2 text-xs font-medium text-sidebar-foreground hover:bg-sidebar-row-hover"
            disabled={change.isPending}
            title={selected.data ? `${label} · ${selected.data}` : label}
          >
            <span className="truncate">{label}</span>
            <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
          </Button>
        ) : (
          <Button variant="ghost" className="h-auto w-full justify-between px-2.5 py-1.5" disabled={change.isPending}>
            <span className="min-w-0 text-left">
              <span className="block truncate">{label}</span>
              {selected.data && <span className="block truncate text-xs text-muted-foreground">{selected.data}</span>}
            </span>
            <ChevronDown className="text-muted-foreground" />
          </Button>
        )}
      </DropdownMenuTrigger>
      <DropdownMenuContent align={compact ? "end" : "start"} className="max-w-sm min-w-52">
        {choices.saved.map(({ target }) => (
          <DropdownMenuItem
            key={JSON.stringify(target)}
            onSelect={() => change.mutate(() => control.selectConnection(target))}
          >
            <span className="wrap-anywhere">
              {target.ssh ?? "This computer"}
              {target.data && ` · ${target.data}`}
            </span>
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => change.mutate(() => control.selectConnection(null))}>
          <Unplug />
          Disconnect
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
