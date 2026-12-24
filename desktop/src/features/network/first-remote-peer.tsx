import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { ContributionReview, confirmedLimits } from "@/features/network/contribution";
import { control, type Connection, type FirstPeer, type NetworkStatus, type Limits } from "@/lib/control";

import { rememberSSH } from "@/features/peer/fleet";

type Props = {
  setPreparing: (busy: boolean) => void;
  ready: (connection: Connection) => void;
  fleet?: NetworkStatus;
  ssh?: string;
  back?: () => void;
};

export function FirstRemotePeer({ ready, setPreparing, fleet, ssh: given = "", back }: Props) {
  const [destination, setDestination] = useState(given);
  const [name, setName] = useState(fleet?.network ?? "");
  const [ssh, setSsh] = useState("");
  const [limits, save] = useState<Limits>({});
  const check = useQuery({
    queryKey: ["check-remote", ssh, fleet?.generation],
    queryFn: () => control.checkRemote(ssh),
    enabled: !!ssh,
    networkMode: "always",
    retry: false,
    staleTime: "static",
    gcTime: 0,
  });
  const setup = useMutation({
    mutationFn: async (request: FirstPeer) => {
      if (!fleet) return control.prepareRemote(request);
      const peerId = await control.addComputer(request, fleet.generation);
      if (!peerId) return null;
      const target = { ssh, data: null };
      const { networkId, fleetId } = fleet.peer!;
      rememberSSH({ generation: fleet.generation, networkId, fleetId, peerId }, target);
      return { target, peerId };
    },
    networkMode: "always",
    retry: false,
    onMutate: () => setPreparing(true),
    onSettled: () => setPreparing(false),
    onSuccess: async (connection, request) => {
      if (connection) return;
      const next = await check.refetch({ throwOnError: true });
      const computer = next.data?.computer;
      const expected = request.computer;
      if (
        !computer?.installed ||
        computer.ssh !== expected.ssh ||
        computer.user !== expected.user ||
        computer.home !== expected.home ||
        computer.boot !== expected.boot ||
        computer.arch !== expected.arch
      ) {
        throw new Error("The computer or installation changed. Check the destination again.");
      }
    },
  });
  const error = check.error ?? setup.error;
  const info = check.data;
  const computer = info?.computer;
  if (setup.data && fleet)
    return (
      <>
        <p role="status">
          Peer started on {ssh}. It will appear in My fleet when the connected peer verifies its fleet binding.
        </p>
        <p className="font-mono text-xs break-all select-text">{setup.data.peerId}</p>
        <Button onClick={() => ready(setup.data!)}>Done</Button>
      </>
    );
  if (setup.data)
    return (
      <>
        <p className="font-medium">Confirm the new peer on {ssh}</p>
        <p>{name} is set up. Check the peer ID, save this connection and choose Start peer.</p>
        <p className="font-mono text-xs break-all select-text">{setup.data.peerId}</p>
        <p>
          Save your fleet secret away from this computer with <code>owc fleet backup my-fleet.key</code> on {ssh}.
          OWC cannot recover it for you.
        </p>
        <Button onClick={() => ready(setup.data!)}>Save and connect</Button>
      </>
    );
  return (
    <>
      {!ssh ? (
        <form
          className="space-y-3"
          onSubmit={(event) => {
            event.preventDefault();
            setSsh(destination.trim());
          }}
        >
          {fleet ? (
            <p>
              Use your own Linux computer. After review, a private invitation containing your fleet secret goes
              directly to that computer over SSH.
            </p>
          ) : (
            <>
              <p>
                This creates a separate network and fleet. To add a computer to your fleet instead, choose Add
                another computer in My fleet.
              </p>
              <label className="block space-y-1">
                Network name
                <Input required value={name} onChange={(e) => setName(e.target.value)} />
              </label>
            </>
          )}
          {!given && (
            <>
              <label className="block space-y-1">
                SSH alias or user@computer
                <Input required value={destination} onChange={(e) => setDestination(e.target.value)} />
              </label>
              <p>Use a computer whose identity you’ve already checked in Terminal.</p>
            </>
          )}
          <Button disabled={!name.trim() || !destination.trim()}>Check computer</Button>
        </form>
      ) : check.isFetching ? (
        <p>Checking Linux, permissions and available resources…</p>
      ) : (
        info &&
        computer &&
        !error && (
          <fieldset disabled={setup.isPending} className="min-w-0 space-y-4">
            <p>
              {ssh} · {computer.user} · Linux {computer.arch} · {info.cores} cores ·{" "}
              {info.memoryMb.toLocaleString()} MB available memory · {info.storageMb.toLocaleString()} MB free
              storage
            </p>
            {info.recommended ? (
              <>
                <p className="select-text">
                  {fleet ? "Add and start a peer in" : "Create a stopped peer in"}{" "}
                  <code>{computer.home}/.local/share/owc/peer</code>. Its peer key stays on {ssh}. Traffic may cost
                  money.
                </p>
                <ContributionReview
                  name={name.trim()}
                  recommended={info.recommended}
                  limits={limits}
                  save={save}
                />
              </>
            ) : (
              <p>
                Install owc v{info.version} at <code>{computer.home}/.local/bin/owc</code> after verifying its
                SHA-256 checksum. Review the contribution before creating a peer.
              </p>
            )}
            <Button
              onClick={() =>
                setup.mutate({
                  computer,
                  limits: info.recommended ? confirmedLimits(limits, info.recommended) : limits,
                  name: name.trim(),
                })
              }
            >
              {setup.isPending
                ? "Preparing…"
                : info.recommended
                  ? fleet
                    ? "Add and start peer"
                    : "Create peer"
                  : "Install and review"}
            </Button>
          </fieldset>
        )
      )}
      {error && (
        <p role="alert" className="text-destructive-foreground select-text">
          {ssh} · {String(error)}
        </p>
      )}
      {(ssh || back) && (
        <Button
          variant="outline"
          disabled={setup.isPending}
          onClick={() => {
            if (!ssh) return back?.();
            setup.reset();
            setSsh("");
            save({});
          }}
        >
          Back
        </Button>
      )}
    </>
  );
}
