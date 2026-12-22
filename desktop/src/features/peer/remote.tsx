import { useMutation } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useChoices } from "@/features/network/queries";
import { control, type Member, type RemoteAction, type Target, type UpdateReview } from "@/lib/control";
import { fleetKey, rememberSSH, savedSSH } from "./fleet";

type Props = {
  member: Member;
  name: string;
  mode: "running" | "recovery" | "stopped" | "rejected" | "unsupported" | null;
  finished: (stopped: boolean) => void;
};

export function RemoteControls({ member, name, mode, finished }: Props) {
  const [choice, choose] = useState<{ action: RemoteAction; recovery: boolean } | null>(null);
  const [lastTarget, setLastTarget] = useState<Target | null>(null);
  const [remembered, setRemembered] = useState(true);
  const stopped = mode === "stopped";
  const recovery = mode === "recovery";
  const saved = useChoices().data?.saved.find((c) => c.peerId === member.peerId)?.target;
  const check = useMutation({
    mutationFn: (target: Target) => control.checkMember(member, target),
    networkMode: "always",
    retry: false,
  });
  const change = useMutation({
    mutationKey: fleetKey(member),
    mutationFn: ({
      installed,
      action,
      recovery,
    }: {
      installed: UpdateReview["installed"];
      action: RemoteAction;
      recovery: boolean;
    }) => control.changeMember(member, installed, action, recovery),
    networkMode: "always",
    retry: false,
    onSuccess: (_, { installed, action }) => {
      choose(null);
      return finished(action === "stop" || (action === "update" && installed.peer?.state === "stopped"));
    },
    onError: () => check.reset(),
  });
  const withdrawn =
    mode === "rejected" ||
    (choice?.recovery && mode === "running") ||
    (mode === "unsupported" && choice?.action !== "update");
  useEffect(() => {
    if (!change.isPending && withdrawn) choose(null);
  }, [withdrawn, change.isPending]);
  const busy = check.isPending || change.isPending;
  const installed = check.data?.installed;
  const confirmedStopped = installed?.peer?.state === "stopped";
  const action = choice?.action === "restart" && confirmedStopped ? "start" : choice?.action;
  const labels = { start: "Start peer", restart: "Restart peer", stop: "Stop peer", update: "Update OWC" };
  const error = check.error ?? change.error;
  const review = (target: Target) => {
    setLastTarget(target);
    change.reset();
    check.mutate(target, {
      onSuccess: () => setRemembered(rememberSSH(member, target)),
    });
  };
  function open(next: RemoteAction) {
    check.reset();
    change.reset();
    choose({ action: next, recovery });
    const destination = savedSSH(member) ?? saved;
    if (destination?.ssh) review(destination);
  }
  const blocked =
    action === "update"
      ? check.data?.blocked
      : action === "start" && !confirmedStopped
        ? "This peer isn’t stopped."
        : action === "stop" && confirmedStopped
          ? "This peer is already stopped."
          : null;
  return (
    <div className="flex flex-wrap gap-2">
      {mode && mode !== "rejected" && (
        <>
          {(recovery || stopped) && (
            <Button variant="outline" size="sm" onClick={() => open(stopped ? "start" : "restart")}>
              {stopped ? "Start peer" : "Restart via SSH"}
            </Button>
          )}
          {mode === "running" && (
            <>
              <Button variant="outline" size="sm" onClick={() => open("restart")}>
                Restart peer
              </Button>
              <Button variant="outline" size="sm" onClick={() => open("stop")}>
                Stop peer
              </Button>
            </>
          )}
          {!recovery && (
            <Button variant="outline" size="sm" onClick={() => open("update")}>
              Update OWC
            </Button>
          )}
        </>
      )}
      <Dialog
        open={!!choice}
        onOpenChange={(open) => {
          if (!open && !busy) choose(null);
        }}
      >
        <DialogContent className="text-sm wrap-anywhere" showCloseButton={!busy}>
          <DialogHeader>
            <DialogTitle>
              {action && labels[action]} · {name}
            </DialogTitle>
            <DialogDescription>
              Only OWC on {installed?.ssh ?? name} will change. SSH settings stay on this desktop.
            </DialogDescription>
          </DialogHeader>
          {!remembered && <p role="alert">Couldn’t save SSH settings on this desktop.</p>}
          {error && (
            <p role="alert" className="text-destructive-foreground">
              {String(error)}
            </p>
          )}
          {check.isPending ? (
            <p>Checking SSH, data folder and peer identity…</p>
          ) : installed && action ? (
            <>
              <p>
                {installed.user} · {installed.ssh} · {installed.data}
              </p>
              <p className="font-mono text-xs select-text">{installed.peer?.peerId}</p>
              <p>
                OWC {installed.version} · {installed.peer?.state}
                {action === "update" && ` → OWC ${check.data!.proposed}`}
              </p>
              <p>
                {blocked ??
                  (confirmedStopped
                    ? action === "update"
                      ? "This peer will stay stopped."
                      : "Start the stopped peer?"
                    : "This interrupts active crawls and queries. The computer will stay on.")}
              </p>
              <DialogFooter>
                <Button disabled={busy} variant="ghost" className="mr-auto" onClick={() => check.reset()}>
                  Change SSH settings
                </Button>
                <Button disabled={busy} variant="outline" onClick={() => choose(null)}>
                  Cancel
                </Button>
                {!blocked && choice && (
                  <Button
                    disabled={busy || !mode || withdrawn}
                    onClick={() => change.mutate({ installed, action, recovery: choice.recovery })}
                  >
                    {busy ? "Working…" : labels[action]}
                  </Button>
                )}
              </DialogFooter>
            </>
          ) : (
            <form
              className="space-y-3"
              onSubmit={(e) => {
                e.preventDefault();
                const input = new FormData(e.currentTarget);
                review({ ssh: String(input.get("ssh")).trim(), data: String(input.get("data")).trim() || null });
              }}
            >
              <p>Use a computer whose identity you’ve already checked in Terminal.</p>
              <label className="block">
                SSH alias or user@computer
                <Input name="ssh" defaultValue={check.variables?.ssh ?? lastTarget?.ssh ?? ""} autoFocus required />
              </label>
              <label className="block">
                Data folder on remote computer (optional)
                <Input
                  name="data"
                  defaultValue={check.variables?.data ?? lastTarget?.data ?? ""}
                  placeholder="/home/alex/.local/share/owc"
                />
              </label>
              <DialogFooter>
                <Button type="button" variant="outline" onClick={() => choose(null)}>
                  Cancel
                </Button>
                <Button>Check computer</Button>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
