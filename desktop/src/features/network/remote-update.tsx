import { useMutation, useQuery } from "@tanstack/react-query";
import { Button } from "@/components/ui/button";
import { control } from "@/lib/control";
import { useChoices } from "@/features/network/queries";

type Props = { ssh: string; back: () => void; setPreparing: (busy: boolean) => void };

export function RemoteUpdate({ ssh, back, setPreparing }: Props) {
  const choices = useChoices();
  const custom = choices.data?.saved.some(({ target }) => target.ssh === ssh && target.data);
  const check = useQuery({
    queryKey: ["inspect-update", ssh],
    queryFn: () => control.inspectUpdate(ssh),
    retry: false,
    staleTime: "static",
    gcTime: 0,
  });
  const update = useMutation({
    mutationFn: control.updateRemote,
    retry: false,
    onMutate: () => setPreparing(true),
    onSettled: async () => {
      await check.refetch();
      setPreparing(false);
    },
  });
  const review = check.isSuccess && !check.isFetching && !update.isPending ? check.data : null;
  const installed = review?.installed;
  const before = update.variables;
  const verified =
    update.isSuccess &&
    before &&
    installed &&
    review &&
    before.user === installed.user &&
    before.home === installed.home &&
    before.ssh === installed.ssh &&
    installed.version === review.proposed &&
    installed.protocol === review.protocol &&
    installed.peer?.networkId === before.peer?.networkId &&
    installed.peer?.peerId === before.peer?.peerId &&
    installed.peer?.state === before.peer?.state;
  const peer = installed?.peer;
  return (
    <>
      <h1 className="text-2xl font-semibold tracking-tight">Update owc on {ssh}</h1>
      {check.isFetching ? (
        <p>Checking the installation and the peer…</p>
      ) : update.isPending ? (
        <p>Verifying the release, updating owc and checking the peer…</p>
      ) : null}
      {update.error && <p role="alert" className="text-destructive-foreground select-text">{String(update.error)}</p>}
      {check.error && <p role="alert" className="text-destructive-foreground select-text">Current state unknown. {String(check.error)}</p>}
      {review && installed && (
        <>
          <p className="select-text">
            {installed.user} · {installed.home}/.local/bin/owc
          </p>
          <p>
            Installed: v{installed.version} · protocol {installed.protocol ?? "unknown"}
            <br />
            App release: v{review.proposed} · protocol {review.protocol}
            <br />
            {installed.protocol == null
              ? "Compatibility unknown"
              : installed.protocol === review.protocol
                ? "Compatible"
                : "Incompatible"}
          </p>
          <div className="divide-y rounded-lg border select-text">
            {peer ? (
              <div className="p-3">
                <b>{peer.name ?? peer.networkId.slice(0, 12)}</b> · {peer.state}
                {!before && !review.blocked && !custom && peer.state === "running" && " · will restart"}
                <details className="text-xs text-muted-foreground">
                  <summary>Check peer ID</summary>
                  Peer: {peer.peerId}
                </details>
              </div>
            ) : <p className="p-3">No peer configured.</p>}
          </div>
          {before ? (
            <>
              {verified && <p>Update verified. Use Find peer to reconnect.</p>}
              {update.isSuccess && !verified && (
                <p role="alert" className="text-destructive-foreground select-text">The installation or peer state changed after the update.</p>
              )}
              {!verified && before.peer && (
                <>
                  <p className="select-text">Before the update: {before.peer.peerId} · {before.peer.state}</p>
                  <p>Check the peer ID before reconnecting. Only restart the peer if it was running before.</p>
                </>
              )}
            </>
          ) : custom ? (
            <p>A saved connection uses a custom data folder. Check all folders and update manually.</p>
          ) : review.blocked ? (
            <p>{review.blocked}</p>
          ) : (
            <form
              className="space-y-4"
              onSubmit={(e) => {
                e.preventDefault();
                update.mutate(installed);
              }}
            >
              <p>
                A running peer will stop, interrupting queries and crawls. A stopped peer stays stopped. The key,
                settings and captures stay in place.
              </p>
              <label className="block">
                <input type="checkbox" required /> Only the default data folder uses this installation.
              </label>
              <Button>Confirm update</Button>
            </form>
          )}
        </>
      )}
      {check.isError && (
        <Button disabled={check.isFetching} onClick={() => void check.refetch()}>
          Check again
        </Button>
      )}
      <Button variant="outline" disabled={update.isPending} onClick={back}>
        Back
      </Button>
    </>
  );
}
