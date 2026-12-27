import { ChevronsUpDown, Plus } from "lucide-react";
import { StateDot } from "@/components/state-dot";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { AddComputer } from "@/features/computers/add";
import { ComputerDialog } from "@/features/computers/details";
import { openDialog, summary, tone, useComputers } from "@/features/computers/list";
import { useWaitingComputers } from "@/features/computers/waiting";
import { useStore } from "@/lib/store";
import { count, fetchMemoryText } from "@/lib/text";

export function ComputersMenu() {
  const { computers, status, member } = useComputers();
  const dialog = useStore(openDialog);
  useWaitingComputers(status?.peer);
  if (!status?.peer) return null;
  const memory = status.peer.fetchMemory;
  const open = dialog && "peerId" in dialog ? computers.find(({ peerId }) => peerId === dialog.peerId) : undefined;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            className="flex h-5 shrink-0 cursor-default items-center gap-1 rounded px-1.5 text-[11px] font-medium whitespace-nowrap text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground"
            title="Your computers"
          >
            {computers.length === 1 ? "This computer" : count(computers.length, "computer")}
            <ChevronsUpDown className="size-3 shrink-0 opacity-70" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="end" className="w-72 max-w-[calc(100vw-2rem)]">
          {computers.map((computer) => (
            <DropdownMenuItem
              key={computer.peerId}
              onSelect={() =>
                openDialog.set(
                  computer.mine || computer.pending ? { peerId: computer.peerId } : { add: computer.ssh },
                )
              }
            >
              <StateDot tone={computer.here && memory?.enough === false ? "warning" : tone(computer)} />
              <span className="min-w-0 flex-1">
                <span className="block truncate">{computer.name}</span>
                {computer.here && memory && (
                  <span className="block text-xs whitespace-normal text-muted-foreground">
                    Fetching: {fetchMemoryText(memory)}
                  </span>
                )}
              </span>
              <span className="shrink-0 text-xs text-muted-foreground">{summary(computer)}</span>
            </DropdownMenuItem>
          ))}
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => openDialog.set({ add: null })}>
            <Plus />
            Add a computer…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {dialog && "add" in dialog && (
        <AddComputer
          address={dialog.add}
          network={status.network}
          others={computers.filter(({ mine, here }) => mine && !here)}
          close={() => openDialog.set(null)}
        />
      )}
      {open && (
        <ComputerDialog
          key={open.peerId}
          computer={open}
          only={computers.filter(({ mine }) => mine).length === 1}
          status={status}
          member={member(open.peerId)}
          close={() => openDialog.set(null)}
        />
      )}
    </>
  );
}
