import { useQuery } from "@tanstack/react-query";
import { Laptop, Pencil, Plus, Server, Trash2 } from "lucide-react";
import { useContext, useState } from "react";
import { RemoteUpdate } from "@/features/network/remote-update";
import { FirstRemotePeer } from "@/features/network/first-remote-peer";
import { OwcLogo } from "@/components/brand/owc-logo";
import { StateLabel } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { RunPeerAction } from "@/features/peers/peer-action";
import type { useStatus } from "@/features/peers/queries";
import { control, type Connection, type Target } from "@/lib/control";
import { connectionLabel, type connectionState } from "@/features/network/connection-state";
import { useChangeConnection, type useChoices } from "@/features/network/queries";

type Props = {
  choices: ReturnType<typeof useChoices>;
  status: ReturnType<typeof useStatus>;
  state: ReturnType<typeof connectionState>;
};

type Editor = { update?: boolean; remote: boolean; previous: Connection | null };

function name(target: Target) {
  return `${target.ssh ?? "This computer"} · ${target.network}${target.data ? ` · ${target.data}` : ""}`;
}

export function StartPage({ choices, status, state }: Props) {
  const [editor, setEditor] = useState<Editor | null>(null);
  const [preparing, setPreparing] = useState(false);
  const [forget, setForget] = useState<Connection | null>(null);
  const change = useChangeConnection();
  const selected = choices.data?.selected;
  const saved = choices.data?.saved ?? [];
  const error = choices.error ?? change.error;

  function choose(next: Editor | null, remove: Connection | null = null) {
    change.reset();
    setEditor(next);
    setForget(remove);
    if (selected && !remove) change.mutate(() => control.selectConnection(null));
  }

  function connect(target: Target) {
    setEditor(null);
    setForget(null);
    change.mutate(() => control.selectConnection(target));
  }

  return (
    <main className="flex h-screen overflow-hidden bg-background text-sm text-foreground">
      <aside className="flex w-72 shrink-0 flex-col border-r bg-sidebar">
        <div data-tauri-drag-region className="flex h-16 shrink-0 items-center px-5 mac:pl-23">
          <OwcLogo className="pointer-events-none h-4 w-auto" />
        </div>
        <fieldset
          disabled={preparing || change.isPending || !choices.data}
          className="min-h-0 min-w-0 flex-1 overflow-y-auto px-3 pb-5"
        >
          <Button variant="ghost" className="w-full justify-start" onClick={() => choose(null)}>
            <Plus />
            New connection
          </Button>
          <h2 className="mt-6 mb-2 px-2 text-xs font-medium text-muted-foreground">Saved connections</h2>
          {!saved.length && <p className="px-2 text-xs text-muted-foreground">No connections saved yet.</p>}
          {saved.map((item) => {
            const { target } = item;
            return (
              <div className="flex items-center rounded-md hover:bg-accent" key={name(target)}>
                <button
                  className="min-w-0 flex-1 px-2 py-2 text-left"
                  title={name(target)}
                  onClick={() => connect(target)}
                >
                  <span className="block truncate font-medium">{target.ssh ?? "This computer"}</span>
                  <span className="block truncate text-xs text-muted-foreground">
                    {target.network}
                    {target.data && ` · ${target.data}`}
                  </span>
                </button>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label={`Edit ${name(target)}`}
                  onClick={() => choose({ remote: !!target.ssh, previous: item })}
                >
                  <Pencil />
                </Button>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label={`Forget ${name(target)}`}
                  onClick={() => choose(null, item)}
                >
                  <Trash2 />
                </Button>
              </div>
            );
          })}
        </fieldset>
      </aside>
      <div className="flex min-w-0 flex-1 flex-col">
        <div
          data-tauri-drag-region
          className="flex h-16 shrink-0 items-center justify-end px-6 text-xs text-muted-foreground"
        >
          <StateLabel tone={state === "waiting" ? "success" : state === "connecting" ? "info" : "idle"}>
            {connectionLabel(state)}
          </StateLabel>
        </div>
        <div className="flex min-h-0 flex-1 overflow-y-auto px-8 pb-12">
          <fieldset
            disabled={change.isPending || !choices.data}
            className="m-auto w-full max-w-md min-w-0 space-y-4 wrap-anywhere"
            aria-live="polite"
          >
            {forget ? (
              <>
                <Heading>Forget this connection?</Heading>
                <p>{name(forget.target)}</p>
                <p className="text-muted-foreground">
                  This removes the saved connection from the app. The peer and its files stay on the computer.
                </p>
                <Button
                  variant="destructive"
                  onClick={() =>
                    change.mutate(() => control.forgetConnection(forget), { onSuccess: () => setForget(null) })
                  }
                >
                  Forget connection
                </Button>
                <Button variant="ghost" onClick={() => setForget(null)}>
                  Cancel
                </Button>
              </>
            ) : selected ? (
              <>
                <p className="font-medium">{name(selected)}</p>
                <Recovery
                  key={choices.data?.generation}
                  target={selected}
                  state={state}
                  status={status}
                  retry={() => connect(selected)}
                  confirm={(c) => change.mutate(() => control.confirmConnection(c))}
                />
                {state === "update-peer" && selected.ssh && !selected.data && (
                  <Button
                    onClick={() =>
                      choose({
                        remote: true,
                        previous: saved.find((c) => name(c.target) === name(selected)) ?? null,
                        update: true,
                      })
                    }
                  >
                    Update remote owc
                  </Button>
                )}
                <Button variant="outline" onClick={() => choose(null)}>
                  Disconnect
                </Button>
              </>
            ) : editor ? (
              <Discover
                key={JSON.stringify(editor)}
                {...editor}
                setPreparing={setPreparing}
                save={(c) =>
                  change.mutate(() => control.saveConnection(c, editor.previous), {
                    onSuccess: () => setEditor(null),
                  })
                }
                connect={connect}
              />
            ) : (
              <>
                <Heading>Connect to a peer</Heading>
                <p className="text-muted-foreground">
                  Choose where your peer runs. You can switch computers or networks without stopping a peer.
                </p>
                <Button
                  className="h-12 w-full justify-start"
                  variant="outline"
                  onClick={() => choose({ remote: false, previous: null })}
                >
                  <Laptop />
                  This computer
                </Button>
                <Button
                  className="h-12 w-full justify-start"
                  variant="outline"
                  onClick={() => choose({ remote: true, previous: null })}
                >
                  <Server />
                  Remote computer via SSH
                </Button>
              </>
            )}
            {change.isPending && <p className="text-muted-foreground">Checking connection…</p>}
            {error && (
              <p role="alert" className="text-destructive-foreground select-text">
                {String(error)}
              </p>
            )}
          </fieldset>
          {choices.isError && <Button onClick={() => void choices.refetch()}>Retry</Button>}
        </div>
      </div>
    </main>
  );
}

function Heading({ children }: { children: string }) {
  return <h1 className="text-2xl font-semibold tracking-tight">{children}</h1>;
}

function Confirm({ connection, save }: { connection: Connection; save: (item: Connection) => void }) {
  return (
    <>
      <p>Check both IDs before saving this connection or replacing its saved IDs.</p>
      <dl className="rounded-lg border bg-muted/30 p-4 text-xs select-text">
        <dt>Network ID</dt>
        <dd className="mt-1 mb-3 font-mono break-all">{connection.networkId ?? "Local store only"}</dd>
        <dt>Peer ID</dt>
        <dd className="mt-1 font-mono break-all">{connection.peerId}</dd>
      </dl>
      <Button onClick={() => save(connection)}>Save and connect</Button>
    </>
  );
}

function Discover({
  update,
  remote,
  previous,
  setPreparing,
  save,
  connect,
}: Editor & {
  setPreparing: (busy: boolean) => void;
  save: (c: Connection) => void;
  connect: (target: Target) => void;
}) {
  const [updating, setUpdating] = useState(!!update);
  const [first, setFirst] = useState(false);
  const [alias, setAlias] = useState(previous?.target.ssh ?? "");
  const [folder, setFolder] = useState(previous?.target.data ?? "");
  const [search, setSearch] = useState(!remote);
  const [candidate, setCandidate] = useState<Connection | null>(null);
  const ssh = remote ? alias.trim() : null;
  const data = folder.trim() || null;
  const networks = useQuery({
    queryKey: ["discover", ssh, data],
    queryFn: () => control.discover(ssh, data),
    enabled: search,
    gcTime: 0,
  });
  if (updating && ssh)
    return <RemoteUpdate ssh={ssh} back={() => setUpdating(false)} setPreparing={setPreparing} />;
  if (first && ssh)
    return (
      <FirstRemotePeer
        ssh={ssh}
        back={() => setFirst(false)}
        setPreparing={setPreparing}
        ready={(item) => {
          setCandidate(item);
          setFirst(false);
        }}
      />
    );
  if (candidate)
    return (
      <>
        <Heading>Confirm connection</Heading>
        {previous && <p className="text-muted-foreground">Replacing {name(previous.target)}</p>}
        <p className="font-medium">{name(candidate.target)}</p>
        <Confirm connection={candidate} save={save} />
        <Button variant="ghost" onClick={() => setCandidate(null)}>
          Back
        </Button>
      </>
    );
  return (
    <>
      <Heading>{previous ? "Edit connection" : remote ? "Remote computer via SSH" : "This computer"}</Heading>
      {previous && <p>Replacing {name(previous.target)}</p>}
      {remote && (
        <form
          className="space-y-3"
          onSubmit={(event) => {
            event.preventDefault();
            if (search) void networks.refetch();
            else setSearch(true);
          }}
        >
          <p className="text-muted-foreground">
            Use a computer you’ve already connected to in Terminal. SSH uses your existing keys. No local peer is
            needed.
          </p>
          <label className="block space-y-1">
            SSH alias or user@computer
            <Input
              required
              value={alias}
              onChange={(e) => {
                setSearch(false);
                setAlias(e.target.value);
              }}
              placeholder="alice@my-vps"
            />
          </label>
          <label className="block space-y-1">
            Remote data folder (optional)
            <Input
              value={folder}
              onChange={(e) => {
                setSearch(false);
                setFolder(e.target.value);
              }}
              placeholder="Default data folder"
            />
          </label>
          <Button disabled={!ssh || networks.isFetching}>Find networks</Button>
        </form>
      )}
      {ssh && !data && (
        <Button
          variant="outline"
          onClick={() => {
            setSearch(false);
            setUpdating(true);
          }}
        >
          Update remote owc
        </Button>
      )}
      {ssh && !previous && !data && (
        <Button
          variant="outline"
          onClick={() => {
            setSearch(false);
            setFirst(true);
          }}
        >
          Set up my first peer in a network
        </Button>
      )}
      {search &&
        (networks.isFetching ? (
          <p>Looking for networks…</p>
        ) : networks.isError ? (
          <>
            <p role="alert" className="select-text">
              {String(networks.error)}
            </p>
            {remote && String(networks.error).includes("Update owc") && (
              <p>
                On Linux, stop the peer, rerun{" "}
                <code className="select-text">curl -fsSL https://openwebcorpus.org/install.sh | sh</code>, then
                restart the peer.
              </p>
            )}
            <Button variant="outline" onClick={() => void networks.refetch()}>
              Retry
            </Button>
          </>
        ) : !networks.data?.length ? (
          <>
            <p>No networks found on {ssh ?? "this computer"}.</p>
            {!remote && !previous && (
              <Button onClick={() => connect({ network: "owc-main", ssh: null, data: null })}>
                Set up local peer
              </Button>
            )}
          </>
        ) : (
          <div className="divide-y rounded-lg border">
            {networks.data.map(({ name, peerId, networkId, state }) => (
              <button
                key={name}
                className="flex w-full items-center justify-between gap-3 px-4 py-3 text-left hover:bg-accent"
                onClick={() => setCandidate({ target: { ssh, data, network: name }, peerId, networkId })}
              >
                <span className="min-w-0 font-medium">{name}</span>
                <span className="shrink-0 text-xs text-muted-foreground">
                  Peer {state === "unresponsive" ? "not answering" : state}
                </span>
              </button>
            ))}
          </div>
        ))}
    </>
  );
}

function Recovery({
  target,
  status,
  state,
  retry,
  confirm,
}: Pick<Props, "status" | "state"> & { target: Target; retry: () => void; confirm: (c: Connection) => void }) {
  const run = useContext(RunPeerAction);
  if (state === "connecting") return <Heading>Checking the peer…</Heading>;
  if (state === "waiting")
    return (
      <>
        <Heading>Waiting for approval</Heading>
        <p>Peer running. An admin needs to approve your access request. This page will update automatically.</p>
      </>
    );
  if (state === "confirm" && status.data?.confirm)
    return (
      <>
        <Heading>Confirm the peer’s identity</Heading>
        <Confirm connection={status.data.confirm} save={confirm} />
      </>
    );
  if (state === "local-stopped" || state === "remote-stopped")
    return (
      <>
        <Heading>Peer stopped</Heading>
        <p className="text-muted-foreground">
          Start this peer to open the workspace. It keeps running when you disconnect or close the window.
        </p>
        <Button onClick={() => run("start")}>Start peer</Button>
      </>
    );
  return (
    <>
      {state === "update-app" ? (
        <>
          <Heading>Update the desktop app</Heading>
          <p>
            This peer uses a newer control protocol. Install the latest Open Web Corpus app on this computer, then
            reopen it.
          </p>
        </>
      ) : state === "update-peer" ? (
        <>
          <Heading>Update the peer</Heading>
          {target.ssh && !target.data ? (
            <p>
              Review all peers sharing this installation before updating. You don’t need a working peer connection.
            </p>
          ) : (
            <>
              <p>
                Stop the older peer on {target.ssh ?? "this computer"}, update owc there and restart the peer. On
                Linux, rerun the installer:
              </p>
              <code className="block rounded-md bg-muted p-3 text-xs select-text">
                curl -fsSL https://openwebcorpus.org/install.sh | sh
              </code>
              <p>On macOS, restart the peer with the current app’s bundled owc.</p>
            </>
          )}
        </>
      ) : (
        <>
          <Heading>{state === "ssh-error" ? "Couldn’t reach the peer via SSH" : "Peer not answering"}</Heading>
          {state === "ssh-error" && (
            <p>
              Peer state unknown. Check the SSH alias, key and socket forwarding, or choose another connection.
            </p>
          )}
          <p role="alert" className="text-xs text-muted-foreground select-text">
            {String(status.error)}
          </p>
        </>
      )}
      <Button onClick={retry}>Retry</Button>
    </>
  );
}
