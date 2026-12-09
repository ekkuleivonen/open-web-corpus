import { Check, ChevronsUpDown } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { StateLabel } from "@/components/state-dot";
import { useNetworks, useSelectNetwork } from "./queries";

export function NetworkSwitcher() {
  const networks = useNetworks().data ?? [];
  const selectNetwork = useSelectNetwork();
  const selected = networks.find((network) => network.selected);

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" className="h-auto w-full justify-between px-2.5 py-1.5">
          <span className="flex min-w-0 flex-col items-start">
            <span className="text-[11px] leading-tight font-normal text-muted-foreground">Network</span>
            <span className="truncate leading-tight">{selected?.name ?? "…"}</span>
          </span>
          <ChevronsUpDown className="text-muted-foreground" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-(--radix-dropdown-menu-trigger-width)">
        <DropdownMenuLabel className="text-[11px] font-medium text-muted-foreground">Networks on this computer</DropdownMenuLabel>
        <DropdownMenuSeparator />
        {networks.map((network) => (
          <DropdownMenuItem key={network.name} onSelect={() => selectNetwork.mutate(network.name)} className="text-[13px]">
            <Check className={network.selected ? "" : "invisible"} />
            <span className="flex-1">{network.name}</span>
            <StateLabel tone={network.peer === "running" ? "success" : network.peer === "unresponsive" ? "warning" : "idle"}>
              {network.peer}
            </StateLabel>
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
