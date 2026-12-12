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
    installed.networks.length === before.networks.length &&
    before.networks.every((n, i) => {
      const now = installed.networks[i];
      return (
        now?.name === n.name && now.networkId === n.networkId && now.peerId === n.peerId && now.state === n.state
      );
    });
  return (
    <>
      <h1 className="text-2xl font-semibold tracking-tight">Update owc on {ssh}</h1>
      {check.isFetching ? (
        <p>Checking the installation and all peers…</p>
      ) : update.isPending ? (
        <p>Verifying the release, updating owc and checking the peers…</p>
      ) : null}
      {update.error && <p role="alert">{String(update.error)}</p>}
      {check.error && <p role="alert">Current state unknown. {String(check.error)}</p>}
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
            {!installed.networks.length && <p className="p-3">No peers configured.</p>}
            {installed.networks.map((n) => (
              <div className="p-3" key={n.name}>
                <b>{n.name}</b> · {n.state}
                {!before && !review.blocked && !custom && n.state === "running" && " · will restart"}
                <details className="text-xs text-muted-foreground">
                  <summary>Check IDs</summary>Network: {n.networkId ?? "not joined"}
                  <br />
                  Peer: {n.peerId}
                </details>
              </div>
            ))}
          </div>
          {before ? (
            <>
              {verified && <p>Update verified. Use Find networks to reconnect.</p>}
              {update.isSuccess && !verified && (
                <p role="alert">The installation or peer states changed after the update.</p>
              )}
              <p>
                Running before the update:{" "}
                {before.networks
                  .filter((n) => n.state === "running")
                  .map((n) => n.name)
                  .join(", ") || "none"}
                .
              </p>
              {!verified && (
                <>
                  <details className="select-text">
                    <summary>
                      Before the update · {before.user} · {before.home}/.local/bin/owc · v{before.version}
                    </summary>
                    {before.networks.map((n) => (
                      <p key={n.name}>
                        {n.name} · {n.state}
                        <br />
                        Network: {n.networkId ?? "not joined"}
                        <br />
                        Peer: {n.peerId}
                      </p>
                    ))}
                  </details>
                  <p>
                    Compare the current states and IDs before reconnecting. Start only previously running peers
                    whose IDs still match.
                  </p>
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
                Running peers will stop, interrupting queries and crawls. Stopped peers stay stopped. Membership,
                settings and captures stay in place.
              </p>
              <label className="block">
                <input type="checkbox" required /> Only the default data folder uses this installation. All
                affected peers are listed above.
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
      <Button variant="ghost" disabled={update.isPending} onClick={back}>
        Back
      </Button>
    </>
  );
}
