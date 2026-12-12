import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { control, type Connection, type FirstPeer } from "@/lib/control";

type Props = {
  ssh: string;
  back: () => void;
  setPreparing: (busy: boolean) => void;
  ready: (connection: Connection) => void;
};

export function FirstRemotePeer({ ssh, back, ready, setPreparing }: Props) {
  const check = useQuery({
    queryKey: ["check-remote", ssh],
    queryFn: () => control.checkRemote(ssh),
    retry: false,
    staleTime: "static",
    gcTime: 0,
  });
  const [request, review] = useState<FirstPeer | null>(null);
  const setup = useMutation({
    mutationFn: control.prepareRemote,
    retry: false,
    onMutate: () => setPreparing(true),
    onSettled: () => setPreparing(false),
    onSuccess: ready,
  });
  const error = check.error ?? setup.error;
  const info = check.data;
  const computer = info?.computer;
  return (
    <>
      <h1 className="text-2xl font-semibold tracking-tight">New peer on {ssh}</h1>
      {check.isPending && <p>Checking Linux, permissions and available resources…</p>}
      {info && computer && (
        <>
          <p>
            {computer.user} · Linux {computer.arch} · {info.cores} cores · {info.memoryMb.toLocaleString()} MB
            available memory · {info.storageMb.toLocaleString()} MB free storage
          </p>
          <p>
            {computer.installed
              ? "Reuse owc"
              : `Install owc v${info.version} after verifying its SHA-256 checksum`}{" "}
            at <code>{computer.home}/.local/bin/owc</code>. The peer key stays on {ssh}. Setup leaves the peer stopped.
          </p>
          <form
            className="space-y-3"
            onSubmit={(event) => {
              event.preventDefault();
              if (request) return;
              const values = new FormData(event.currentTarget);
              review({ computer, network: String(values.get("network")) });
            }}
          >
            <fieldset hidden={!!request} className="space-y-3">
              <label className="block">
                Peer folder name
                <Input name="network" required pattern="[a-z0-9][a-z0-9\-]{0,62}" defaultValue="owc-main" />
              </label>
              <Button>Review setup</Button>
            </fieldset>
          </form>
          {request && (
            <>
              <p className="select-text">Create a standalone peer in <code>{computer.home}/.local/share/owc/networks/{request.network}</code>.</p>
              <p>Sites will see this computer’s IP address when it fetches pages. Traffic may cost money.</p>
              <p>After setup, check the peer ID, save the connection and choose Start peer.</p>
              <Button disabled={setup.isPending || setup.isError} onClick={() => setup.mutate(request)}>
                {setup.isPending ? "Preparing peer…" : "Create peer"}
              </Button>
            </>
          )}
        </>
      )}
      {error && (
        <p role="alert" className="select-text">
          {String(error)}
        </p>
      )}
      <Button
        variant="ghost"
        disabled={setup.isPending}
        onClick={() => (request && !setup.isError ? review(null) : back())}
      >
        Back
      </Button>
    </>
  );
}
