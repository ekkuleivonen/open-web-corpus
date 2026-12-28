import { useIsMutating, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useContext, useState } from "react";
import { useOptionalResearch } from "@/app/research";
import { StateDot } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import { Problem, Row, Shell, Working } from "@/features/computers/parts";
import { type Computer, openDialog, refusal, refusals, summary, tone } from "@/features/computers/list";
import { handoverProblem, handoverProgress, useStep } from "@/features/computers/steps";
import { changes, Editor } from "@/features/network/contribution";
import { replacingPeer, useChangeConnection } from "@/features/network/queries";
import { DeletePeer } from "@/features/network/setup";
import { BrowserStatusSection } from "@/features/peer/browser-status";
import { LogEntries } from "@/features/peer/details";
import { fleetKey, request } from "@/features/peer/fleet";
import { RunPeerAction } from "@/features/peer/peer-action";
import { control, type Member, type NetworkStatus, type Operation, type PeerDetails } from "@/lib/control";
import { amount, fetchMemoryText } from "@/lib/text";

type Props = { computer: Computer; only: boolean; status: NetworkStatus; member: Member; close: () => void };

export function ComputerDialog({ computer, only, status, member, close }: Props) {
  const [page, open] = useState<"remove" | "logs" | "edit" | null>(null);
  const research = useOptionalResearch();
  const run = useContext(RunPeerAction);
  const client = useQueryClient();
  const { details, here } = computer;
  const older = useQuery({ queryKey: ["older-data"], queryFn: control.olderData, enabled: here, networkMode: "always" });
  const save = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: (operation: Operation) => request(member, operation),
    onSuccess: (info) => client.setQueryData(fleetKey(member), info),
  });
  const repair = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: async (action: "restart" | "update") => {
      const { installed, blocked } = await control.checkMember(member, { ssh: computer.ssh, data: null });
      if (action === "update" && blocked) throw new Error(blocked);
      const wanted = action === "restart" && installed.peer?.state === "stopped" ? "start" : action;
      await control.changeMember(member, installed, wanted, false);
    },
    onSettled: () => client.invalidateQueries({ queryKey: fleetKey(member) }),
  });

  if (page === "remove")
    return here ? (
      <ResetHere only={only} close={close} />
    ) : (
      <RemoveComputer computer={computer} close={close} />
    );
  if (page === "edit" && details?.limits)
    return (
      <Editor
        name={computer.name}
        limits={details.limits}
        recommended={details.recommended}
        maximum={{
          ...details.capacity,
          disk_bytes: details.available.disk_bytes == null ? null : details.available.disk_bytes + details.storedBytes,
        }}
        storedBytes={details.storedBytes}
        cancel={() => open(null)}
        save={(next) => {
          save.mutate({ Edit: changes(details.limits!, next) });
          open(null);
        }}
      />
    );
  const note = summary(computer);
  const reason = refusal(computer);
  const decide = (discard: boolean) => {
    const { [computer.ssh!]: refused, ...others } = refusals.get();
    refusals.set(discard ? { ...others, [computer.ssh!]: { ...refused, discard } } : others);
  };
  return (
    <Shell title={computer.name} className="flex flex-col sm:max-w-xl" close={close}>
      <dl className="divide-y text-[13px]">
        <Row label="OWC">
          <span className="inline-flex items-center gap-1.5">
            <StateDot tone={tone(computer)} />
            {note ?? "Running"}
            {details && ` · v${details.version}`}
          </span>
        </Row>
        {computer.ssh && <Row label="Address">{computer.ssh.replace("ssh://", "")}</Row>}
        {details && <Offer details={details} edit={computer.state === "running" ? () => open("edit") : undefined} />}
        {here && (
          <Row label="Fetching">
            {status.peer?.fetchMemory ? fetchMemoryText(status.peer.fetchMemory) : "Memory unknown"}
          </Row>
        )}
        {details && <Row label="Stored">{details.storedBytes ? amount("disk_bytes", details.storedBytes) : "Nothing yet"}</Row>}
        {older.data?.map(({ folder, bytes }) => (
          <Row key={folder} label="Older data OWC can’t read">
            {amount("disk_bytes", bytes)}
            <span className="block text-xs break-all text-muted-foreground select-text">{folder}</span>
          </Row>
        ))}
      </dl>
      {here && status.peer?.browser && (status.peer.lock || status.peer.browser.allowNoSandbox || status.peer.browser.problem) && (
        <BrowserStatusSection browser={status.peer.browser} generation={status.generation} />
      )}
      {computer.problem && computer.state !== "offline" && <Problem error={computer.problem} />}
      <Problem error={reason ?? save.error ?? repair.error} />
      {page === "logs" && details && (
        <div
          role="region"
          aria-label="Logs"
          tabIndex={0}
          className="min-h-32 space-y-2 overflow-y-auto overscroll-contain rounded-md border p-3 text-xs outline-none focus-visible:ring-1 focus-visible:ring-ring"
        >
          <LogEntries logs={details.logs} />
        </div>
      )}
      {repair.isPending && <Working>{repair.variables === "update" ? "Updating it…" : "Restarting it…"}</Working>}
      <DialogFooter>
        <Button variant="ghost" className="text-destructive-foreground sm:mr-auto" onClick={() => open("remove")}>
          {here && only ? "Delete everything…" : "Remove…"}
        </Button>
        {(here || details) && (
          <Button
            variant="outline"
            onClick={() => {
              if (!here || !research) return open(page === "logs" ? null : "logs");
              research.openOperational("logs");
              close();
            }}
          >
            Logs
          </Button>
        )}
        {reason && (
          <>
            <Button variant="outline" onClick={() => decide(false)}>Wait</Button>
            <Button variant="destructive" onClick={() => decide(true)}>Delete anyway</Button>
          </>
        )}
        {computer.state === "update" && computer.ssh && (
          <Button variant="outline" disabled={repair.isPending} onClick={() => repair.mutate("update")}>
            Update
          </Button>
        )}
        {computer.ssh && computer.state === "offline" && !computer.pending && (
          <Button variant="outline" onClick={() => openDialog.set({ add: computer.ssh })}>
            Find it
          </Button>
        )}
        {(here || (computer.ssh && computer.mine && computer.state !== "offline")) && (
          <Button
            variant="outline"
            disabled={repair.isPending}
            onClick={() => {
              if (!here) return repair.mutate("restart");
              run("restart");
              close();
            }}
          >
            Restart
          </Button>
        )}
      </DialogFooter>
    </Shell>
  );
}

function Offer({ details, edit }: { details: PeerDetails; edit?: () => void }) {
  const { cpu_millicores, memory_bytes, disk_bytes } = details.contribution;
  return (
    <Row label="Can use">
      {amount("cpu_millicores", cpu_millicores)} · {amount("memory_bytes", memory_bytes)} memory ·{" "}
      {amount("disk_bytes", disk_bytes)}
      {edit && details.limits && (
        <Button variant="link" size="xs" className="ml-2 h-auto px-0" onClick={edit}>
          Change
        </Button>
      )}
    </Row>
  );
}

export function RemoveComputer({ computer, close }: { computer: Computer; close: () => void }) {
  const change = useChangeConnection();
  const { name, ssh, peerId, state, mine } = computer;
  const reachable = !!ssh && mine && state !== "offline";
  const remove = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: async (discard: boolean) => {
      if (!mine) return change.mutateAsync(() => control.forgetComputer(ssh!));
      if (reachable) return change.mutateAsync(() => control.removeComputer(peerId, ssh, discard));
      if (ssh) await change.mutateAsync(() => control.markComputers(peerId, "remove"));
      return change.mutateAsync(() => control.removeComputer(peerId, null, false));
    },
    onSuccess: close,
  });
  const step = useStep(ssh, remove.isPending);
  const stalled = handoverProblem(remove.error);
  if (remove.isPending) {
    const cancel = () => {
      if (reachable && step?.step !== "resetting") void control.cancelRemoval(peerId);
    };
    return (
      <Shell title={`Removing ${name}`} close={cancel}>
        <Working>{reachable ? handoverProgress(step) : "Removing…"}</Working>
        {reachable && step?.step !== "resetting" && (
          <DialogFooter>
            <Button variant="outline" onClick={cancel}>Cancel</Button>
          </DialogFooter>
        )}
      </Shell>
    );
  }
  return (
    <Shell title={`Remove ${name}?`} close={close}>
      <p className="text-[13px] wrap-anywhere select-text">
        {!mine
          ? "It leaves your list. Nothing changes on it."
          : stalled
            ? stalled
            : reachable
              ? "OWC hands the pages to other computers in the network before resetting this computer. It starts the peer if it’s stopped."
              : ssh
                ? "It’s off, so it leaves your computers now and is reset when it’s back. Pages only it has are copied first."
                : "It’s no longer one of your computers. OWC can’t reset it from here, so its pages stay on it."}
      </p>
      {!stalled && <Problem error={remove.error} />}
      <DialogFooter>
        <Button variant="outline" onClick={close}>
          Cancel
        </Button>
        {stalled && <Button variant="outline" onClick={() => remove.mutate(false)}>Wait</Button>}
        <Button variant="destructive" onClick={() => remove.mutate(!!stalled)}>
          {stalled ? "Delete anyway" : "Remove"}
        </Button>
      </DialogFooter>
    </Shell>
  );
}

function ResetHere({ only, close }: { only: boolean; close: () => void }) {
  const deleting = useIsMutating({ mutationKey: replacingPeer }) > 0;
  return (
    <Shell
      title={only ? "Delete everything on this computer?" : "Remove this computer?"}
      close={() => !deleting && close()}
    >
      <div className="space-y-3 text-[13px]">
        <DeletePeer close={close} />
      </div>
    </Shell>
  );
}
