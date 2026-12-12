import { ChevronsUpDown, Unplug } from "lucide-react";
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

export function NetworkSwitcher() {
  const choices = useChoices().data;
  const change = useChangeConnection();
  const selected = choices?.selected;
  if (!selected) return null;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" className="h-auto w-full justify-between px-2.5 py-1.5" disabled={change.isPending}>
          <span className="min-w-0 text-left">
            <span className="block truncate text-xs font-normal text-muted-foreground">
              {selected.ssh ?? "This computer"}
            </span>
            <span className="block truncate">{selected.network}</span>
          </span>
          <ChevronsUpDown className="text-muted-foreground" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-w-sm min-w-52">
        {choices.saved.map(({ target }) => (
          <DropdownMenuItem
            key={JSON.stringify(target)}
            onSelect={() => change.mutate(() => control.selectConnection(target))}
          >
            <span className="wrap-anywhere">
              {target.ssh ?? "This computer"} · {target.network}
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
