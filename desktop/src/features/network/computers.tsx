import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { StateDot } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { FirstRemotePeer } from "@/features/network/first-remote-peer";
import { useChangeConnection } from "@/features/network/queries";
import { RemoteUpdate } from "@/features/network/remote-update";
import { control, type Choices, type Connection, type PeerEntry, type Target } from "@/lib/control";

export const thisComputer: Target = { ssh: null, data: null };

export function computerName(target: Target) {
  return `${target.ssh ?? "This computer"}${target.data ? ` · ${target.data}` : ""}`;
}

export function sameComputer(a: Target | null | undefined, b: Target) {
  return !!a && a.ssh === b.ssh && a.data === b.data;
}

export function computers(choices: Choices) {
  return [thisComputer, ...choices.saved.map(({ target }) => target).filter(({ ssh }) => ssh)];
}

export function openComputer(choices: Choices, target: Target) {
  const saved = choices.saved.some((connection) => sameComputer(connection.target, target));
  return target.ssh || saved ? control.selectConnection(target) : control.quickStart(choices.generation);
}

export function useComputer({ ssh, data }: Target, enabled = true) {
  return useQuery({
    queryKey: ["computer", ssh, data],
    queryFn: () => control.discover(ssh, data),
    enabled,
    retry: false,
    networkMode: "always",
  });
}

function peerState(peer: PeerEntry | null) {
  if (!peer) return "No peer yet";
  if (peer.state === "stopped") return "Peer stopped";
  if (peer.state === "unresponsive") return "Not answering";
  if (peer.state === "incompatible") return "Needs an update";
  return peer.solo ? "On your own" : (peer.name ?? peer.networkId.slice(0, 12));
}

export function ComputerLabel({ target, network }: { target: Target; network?: string }) {
  const computer = useComputer(target, network === undefined);
  const running = network !== undefined || (!computer.isFetching && computer.data?.state === "running");
  return (
    <>
      <StateDot tone={running ? "success" : "idle"} />
      <span className="min-w-0 flex-1 wrap-anywhere">{computerName(target)}</span>
      <span className="shrink-0 text-xs text-muted-foreground">
        {network ??
          (computer.isFetching ? "Checking…" : computer.isError ? "Can’t reach it" : peerState(computer.data ?? null))}
      </span>
    </>
  );
}

export function ForgetComputer({ connection, close }: { connection: Connection; close: () => void }) {
  const change = useChangeConnection();
  return (
    <Dialog open onOpenChange={(open) => !open && !change.isPending && close()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Forget {computerName(connection.target)}?</DialogTitle>
          <DialogDescription>It leaves your list. Its peer and files stay on that computer.</DialogDescription>
        </DialogHeader>
        {change.error && (
          <p role="alert" className="text-sm text-destructive-foreground select-text">
            {String(change.error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="destructive"
            disabled={change.isPending}
            onClick={() => change.mutate(() => control.forgetConnection(connection), { onSuccess: close })}
          >
            Forget
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function ConnectComputer({ saved, close }: { saved: Connection[]; close: () => void }) {
  const [page, open] = useState<"find" | "update" | "create">("find");
  const [alias, setAlias] = useState("");
  const [folder, setFolder] = useState("");
  const [target, setTarget] = useState<Target | null>(null);
  const [busy, setBusy] = useState(false);
  const change = useChangeConnection();
  const found = useQuery({
    queryKey: ["discover", target],
    queryFn: () => control.discover(target!.ssh, target!.data),
    enabled: !!target,
    retry: false,
    gcTime: 0,
    networkMode: "always",
  });
  const peer = target && !found.isFetching ? found.data : undefined;
  const known = target && saved.find((connection) => sameComputer(connection.target, target));
  const previous = known && peer && known.peerId !== peer.peerId ? known.peerId : null;
  const outdated = peer?.state === "incompatible" || (found.isError && String(found.error).includes("Update owc"));
  const save = (connection: Connection) => change.mutate(() => control.saveConnection(connection), { onSuccess: close });
  const edit = (set: (value: string) => void) => (event: React.ChangeEvent<HTMLInputElement>) => {
    set(event.target.value);
    setTarget(null);
    change.reset();
  };
  return (
    <Dialog open onOpenChange={(open) => !open && !busy && !change.isPending && close()}>
      <DialogContent className="text-sm" showCloseButton={!busy}>
        <DialogHeader>
          <DialogTitle>Connect to a computer over SSH</DialogTitle>
          <DialogDescription>
            {page === "find" ? "Use one you’ve already signed in to from Terminal." : computerName(target!)}
          </DialogDescription>
        </DialogHeader>
        {page === "update" ? (
          <RemoteUpdate
            ssh={target!.ssh!}
            back={() => {
              open("find");
              void found.refetch();
            }}
            setPreparing={setBusy}
          />
        ) : page === "create" ? (
          <FirstRemotePeer ssh={target!.ssh!} back={() => open("find")} setPreparing={setBusy} ready={save} />
        ) : (
          <>
            <form
              className="space-y-3"
              onSubmit={(event) => {
                event.preventDefault();
                const next = { ssh: alias.trim(), data: folder.trim() || null };
                if (sameComputer(target, next)) void found.refetch();
                else setTarget(next);
              }}
            >
              <label className="block space-y-1">
                SSH alias or user@computer
                <Input autoFocus required value={alias} onChange={edit(setAlias)} placeholder="alice@my-vps" />
              </label>
              <details>
                <summary className="text-xs text-muted-foreground">Data in another folder</summary>
                <Input
                  className="mt-2"
                  aria-label="Data folder on that computer"
                  value={folder}
                  onChange={edit(setFolder)}
                  placeholder="/srv/owc"
                />
              </details>
              {!peer && (
                <Button variant="outline" disabled={!alias.trim() || found.isFetching}>
                  {found.isFetching ? "Looking for a peer…" : "Find peer"}
                </Button>
              )}
            </form>
            {peer && (
              <dl className="space-y-2 rounded-lg border bg-muted/30 p-3 text-xs select-text" aria-label="Peer found">
                <div>
                  <dt className="text-muted-foreground">Network</dt>
                  <dd className="mt-0.5">{peerState(peer)}</dd>
                </div>
                {previous && (
                  <div>
                    <dt className="text-muted-foreground">Saved peer ID</dt>
                    <dd className="mt-0.5 font-mono break-all">{previous}</dd>
                  </div>
                )}
                <div>
                  <dt className="text-muted-foreground">{previous ? "New peer ID" : "Peer ID"}</dt>
                  <dd className="mt-0.5 font-mono break-all">{peer.peerId}</dd>
                </div>
              </dl>
            )}
            {peer === null && (
              <p>
                {target!.ssh} has no peer yet. To add it to your fleet, choose Add another computer in My fleet.
              </p>
            )}
            {(found.error || change.error) && !found.isFetching && (
              <p role="alert" className="text-destructive-foreground select-text">
                {String(found.error ?? change.error)}
              </p>
            )}
            <DialogFooter className="empty:hidden">
              {outdated && !target?.data && (
                <Button variant="outline" onClick={() => open("update")}>
                  Update owc there…
                </Button>
              )}
              {peer === null && !target?.data && (
                <Button variant="outline" onClick={() => open("create")}>
                  Start a new network there…
                </Button>
              )}
              {peer && (
                <Button
                  variant={previous ? "destructive" : "outline"}
                  disabled={change.isPending}
                  onClick={() => save({ target: target!, peerId: peer.peerId })}
                >
                  {previous ? "Replace and connect" : "Connect"}
                </Button>
              )}
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
