import { ChevronsUpDown, Mail, Plus, X } from "lucide-react";
import { useState } from "react";
import { useOptionalResearch } from "@/app/research";
import { joiningIn, reportActionError } from "@/app/session";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  ComputerLabel,
  computerName,
  computers,
  ConnectComputer,
  ForgetComputer,
  openComputer,
  sameComputer,
} from "@/features/network/computers";
import { useStatus } from "@/features/peer/queries";
import { useChoices, useChangeConnection } from "./queries";

export function NetworkSwitcher() {
  const choices = useChoices().data;
  const status = useStatus().data;
  const change = useChangeConnection();
  const research = useOptionalResearch();
  const [dialog, show] = useState<"connect" | "forget" | null>(null);
  const selected = choices?.selected;
  if (!selected) return null;
  const connection = choices.saved.find(({ target }) => sameComputer(target, selected));
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            className="flex h-5 max-w-44 shrink-0 cursor-default items-center gap-1 rounded px-1.5 text-[11px] font-medium whitespace-nowrap text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground disabled:opacity-50"
            disabled={change.isPending}
            title={computerName(selected)}
          >
            <span className="truncate">{selected.ssh ?? "This computer"}</span>
            <ChevronsUpDown className="size-3 shrink-0 opacity-70" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="end" className="w-72 max-w-[calc(100vw-2rem)]">
          {computers(choices).map((target) => {
            const current = sameComputer(selected, target);
            return (
              <DropdownMenuItem
                key={computerName(target)}
                aria-current={current || undefined}
                className="aria-current:bg-selected"
                onSelect={() => {
                  if (!current)
                    change.mutate(() => openComputer(choices, target), { onError: reportActionError });
                }}
              >
                <ComputerLabel
                  target={target}
                  network={current && status?.peer ? (status.peer.solo ? "On your own" : status.network) : undefined}
                />
              </DropdownMenuItem>
            );
          })}
          <DropdownMenuItem onSelect={() => show("connect")}>
            <Plus />
            Connect to a computer over SSH…
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          {selected.ssh ? (
            <DropdownMenuItem onSelect={() => show("forget")}>
              <X />
              Forget {computerName(selected)}…
            </DropdownMenuItem>
          ) : (
            research && (
              <DropdownMenuItem
                onSelect={() => {
                  if (!status?.peer?.solo) joiningIn.set(choices.generation);
                  research.openOperational("network");
                }}
              >
                <Mail />
                Join a network…
              </DropdownMenuItem>
            )
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      {dialog === "connect" && <ConnectComputer saved={choices.saved} close={() => show(null)} />}
      {dialog === "forget" && connection && <ForgetComputer connection={connection} close={() => show(null)} />}
    </>
  );
}
