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
      <h1 className="text-2xl font-semibold tracking-tight">First peer on {ssh}</h1>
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
            at <code>{computer.home}/.local/bin/owc</code>. The member key stays on {ssh}. No start at boot.
          </p>
          <form
            className="space-y-3"
            onSubmit={(event) => {
              event.preventDefault();
              if (request) return;
              const values = new FormData(event.currentTarget);
              const field = (key: string) => String(values.get(key) ?? "").trim();
              review({
                computer,
                network: field("network"),
                networkId: field("networkId"),
                address: field("address"),
                note: field("note"),
                storage: field("storage"),
                memory: field("memory"),
                bandwidth: field("bandwidth"),
                cores: Number(field("cores")),
              });
            }}
          >
            <fieldset hidden={!!request} className="space-y-3">
              <p>
                Only for new members. If you already belong to this network, don’t create another membership.
                One-time codes aren’t supported here.
              </p>
              <label className="block">
                Network name
                <Input name="network" required pattern="[a-z0-9][a-z0-9\-]{0,62}" placeholder="lab" />
              </label>
              <label className="block">
                Network ID
                <Input name="networkId" required pattern="[a-fA-F0-9]{64}" placeholder="64 hexadecimal digits" />
              </label>
              <label className="block">
                Peer address
                <Input name="address" required pattern="/.*" placeholder="/ip4/…/udp/…/quic-v1" />
              </label>
              <label className="block">
                Note for admins (optional)
                <Input name="note" maxLength={280} />
              </label>
              <h2 className="font-medium">Resource offer</h2>
              <div className="grid grid-cols-2 gap-3">
                <label>
                  Storage
                  <Input name="storage" required placeholder="10GB" />
                </label>
                <label>
                  Daily bandwidth
                  <Input name="bandwidth" required placeholder="1GB/day" />
                </label>
                <label>
                  Memory
                  <Input name="memory" required placeholder="512MB" />
                </label>
                <label>
                  CPU cores
                  <Input name="cores" type="number" min={1} max={info.cores} required defaultValue={1} />
                </label>
              </div>
              <Button>Review setup</Button>
            </fieldset>
          </form>
          {request && (
            <>
              <div className="space-y-2 rounded-lg border p-4 select-text">
                <p>
                  Prepare an access request in{" "}
                  <code>
                    {computer.home}/.local/share/owc/networks/{request.network}
                  </code>
                  .
                </p>
                <p>Network ID: {request.networkId}</p>
                <p>Peer address: {request.address}</p>
                {request.note && <p>Note: {request.note}</p>}
                <p>
                  Offer: {request.storage} storage, {request.bandwidth}, {request.memory} memory, {request.cores}{" "}
                  CPU cores. These aren’t hard limits.
                </p>
              </div>
              <p>
                Sites see this remote computer’s IP address when it fetches pages. They may rate-limit or challenge
                it. Traffic may cost money.
              </p>
              <p>
                Resuming keeps the original keys, address and note. After setup, check both IDs, save the
                connection and choose Start peer to send the request.
              </p>
              <Button disabled={setup.isPending || setup.isError} onClick={() => setup.mutate(request)}>
                {setup.isPending ? "Preparing peer…" : "Confirm offer and prepare peer"}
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
