import { useQuery } from "@tanstack/react-query";
import { Laptop, Pencil, Plus, Server, Trash2 } from "lucide-react";
import { useContext, useEffect, useRef, useState } from "react";
import { setupIntent } from "@/app/session";
import { RemoteUpdate } from "@/features/network/remote-update";
import { Replacing, Setup, type Completion } from "@/features/network/setup";
import { FirstRemotePeer } from "@/features/network/first-remote-peer";
import { OwcLogo } from "@/components/brand/owc-logo";
import { LoadingTiles } from "@/components/loading-progress";
import { StateLabel } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { RunPeerAction } from "@/features/peer/peer-action";
import type { useStatus } from "@/features/peer/queries";
import { control, type Connection, type Target } from "@/lib/control";
import { connectionLabel, type connectionState } from "@/features/network/connection-state";
import { useChangeConnection, type useChoices } from "@/features/network/queries";
import { useStore } from "@/lib/store";
import { UpdatePill } from "@/features/update/update-pill";

type Props = {
  finish: (done: Completion) => void;
  choices: ReturnType<typeof useChoices>;
  status: ReturnType<typeof useStatus>;
  state: ReturnType<typeof connectionState>;
};

type Editor = { update?: boolean; remote: boolean; previous: Connection | null };

function name(target: Target) {
  return `${target.ssh ?? "This computer"}${target.data ? ` · ${target.data}` : ""}`;
}

export function StartPage({ choices, status, state, finish }: Props) {
  const intent = useStore(setupIntent);
  const [picker, setPicker] = useState(intent === "picker");
  const [remote, setRemote] = useState(intent === "remote");
  const [editor, setEditor] = useState<Editor | null>(null);
  const [preparing, setPreparing] = useState(false);
  const [forget, setForget] = useState<Connection | null>(null);
  const [updating, setUpdating] = useState(false);
  const [startingSolo, setStartingSolo] = useState(false);
  const autoStartedGeneration = useRef<number | null>(null);
  const change = useChangeConnection();
  const selected = choices.data?.selected;
  const saved = choices.data?.saved ?? [];
  const error = choices.error ?? change.error;

  useEffect(() => {
    if (intent === "picker") {
      setPicker(true);
      setRemote(false);
      setupIntent.set("welcome");
    } else if (intent === "remote") {
      setRemote(true);
      setPicker(false);
      setupIntent.set("welcome");
    }
  }, [intent]);
  const canAutoStart = Boolean(
    choices.data &&
      !selected &&
      saved.length === 0 &&
      !picker &&
      !remote &&
      intent === "auto" &&
      typeof control?.quickStart === "function",
  );

  useEffect(() => {
    if (!canAutoStart || !choices.data) return;
    const gen = choices.data.generation;
    if (autoStartedGeneration.current === gen) return;
    autoStartedGeneration.current = gen;
    setStartingSolo(true);
    change.mutate(() => control.quickStart(gen), {
      onError: () => {
        setStartingSolo(false);
        setupIntent.set("welcome");
      },
      onSuccess: () => {
        setStartingSolo(false);
      },
    });
  }, [canAutoStart, choices.data]);

  function choose(next: Editor | null, remove: Connection | null = null) {
    change.reset();
    setupIntent.set("welcome");
    setPicker(true);
    setRemote(false);
    setEditor(next);
    setForget(remove);
    if (selected && !remove) change.mutate(() => control.selectConnection(null));
  }

  function connect(target: Target) {
    setEditor(null);
    setForget(null);
    change.mutate(() => control.selectConnection(target));
  }

  if (!choices.data && !choices.error) {
    return (
      <main className="grid h-screen place-items-center text-sm text-muted-foreground" role="status">
        Checking saved connections…
      </main>
    );
  }
  if (!selected && !picker && !remote && choices.data) {
    if (startingSolo && intent === "auto") {
      return (
        <main className="flex h-screen flex-col bg-background text-sm text-foreground">
          <div data-tauri-drag-region className="flex h-16 shrink-0 items-center px-5 mac:pl-23">
            <OwcLogo className="pointer-events-none h-4 w-auto" />
          </div>
          <div className="m-auto flex max-w-sm flex-col items-center gap-4 px-6 text-center" role="status" aria-live="polite">
            <LoadingTiles />
            <div className="space-y-1">
              <h1 className="text-lg font-semibold tracking-tight">Setting up your workspace…</h1>
              <p className="text-xs text-muted-foreground">Starting Open Web Corpus on this computer.</p>
            </div>
            <Button
              variant="link"
              size="sm"
              onClick={() => {
                setStartingSolo(false);
                setupIntent.set("join");
              }}
            >
              Have an invitation? Join a network
            </Button>
          </div>
        </main>
      );
    }
    return (
      <Setup
        saved={saved.length}
        key={`${choices.data.generation}-${intent}`}
        generation={choices.data.generation}
        initialPage={intent === "join" ? "join" : "welcome"}
        connect={() => setPicker(true)}
        remote={() => setRemote(true)}
        finish={finish}
      />
    );
  }
  return (
    <main className="flex h-screen overflow-hidden bg-background text-sm text-foreground">
      <aside className="flex w-64 shrink-0 flex-col border-r bg-sidebar">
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
            const current = forget?.target ?? editor?.previous?.target ?? selected;
            return (
              <div className="flex items-center gap-2 rounded-md pr-1 hover:bg-accent has-aria-current:bg-selected" key={name(target)}>
                <button
                  className="min-w-0 flex-1 px-2 py-2 text-left"
                  title={name(target)}
                  aria-current={!!current && target.ssh === current.ssh && target.data === current.data}
                  onClick={() => connect(target)}
                >
                  <span className="block truncate text-[13px] font-medium">{target.ssh ?? "This computer"}</span>
                  <span className="block truncate font-mono text-[11px] text-muted-foreground">
                    {item.peerId.slice(0, 12)}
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
        <div className="flex items-center justify-between border-t px-4 py-2.5 text-[11px] text-muted-foreground">
          <UpdatePill />
        </div>
      </aside>
      <div className="flex min-w-0 flex-1 flex-col">
        <div
          data-tauri-drag-region
          className="flex h-16 shrink-0 items-center justify-end px-6 text-xs text-muted-foreground"
        >
          <StateLabel tone={state === "connecting" ? "info" : "idle"}>{connectionLabel(state)}</StateLabel>
        </div>
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center-safe overflow-y-auto px-8 pb-12" aria-live="polite">
          <fieldset
            disabled={change.isPending || !choices.data}
            className="flex w-full max-w-md min-w-0 shrink-0 flex-wrap items-center gap-2 wrap-anywhere [&>:not(button)]:my-1 [&>:not(button)]:w-full"
          >
            {!selected && !preparing && (
              <Button
                variant="ghost"
                className="-ml-3 mr-auto"
                onClick={() => {
                  choose(null);
                  setPicker(false);
                }}
              >
                Back to Welcome
              </Button>
            )}
            {remote && !selected ? (
              <FirstRemotePeer
                setPreparing={setPreparing}
                ready={(connection) => {
                  change.mutate(() => control.saveConnection(connection, null), {
                    onSuccess: () => setRemote(false),
                  });
                }}
              />
            ) : forget ? (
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
                <Button variant="outline" onClick={() => setForget(null)}>
                  Cancel
                </Button>
              </>
            ) : selected ? (
              <>
                <p className="font-medium">{name(selected)}</p>
                {updating ? (
                  <Heading>Updating the peer…</Heading>
                ) : (
                  <Recovery
                    key={choices.data?.generation}
                    target={selected}
                    state={state}
                    status={status}
                    retry={() => connect(selected)}
                    update={() => {
                      setUpdating(true);
                      change.mutate(() => control.peerAction("update", choices.data!.generation), {
                        onSettled: () => setUpdating(false),
                      });
                    }}
                    confirm={(c) => change.mutate(() => control.confirmConnection(c))}
                  />
                )}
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
                remove={(fingerprint) =>
                  change.mutate(() => control.deletePeer(fingerprint, choices.data!.generation), {
                    onSuccess: () => {
                      setEditor(null);
                      setPicker(false);
                    },
                  })
                }
                save={(c) =>
                  change.mutate(() => control.saveConnection(c, editor.previous), {
                    onSuccess: () => setEditor(null),
                  })
                }
              />
            ) : (
              <>
                <Heading>Connect to an existing peer</Heading>
                <p className="text-muted-foreground">
                  Choose a computer. Switching connections leaves the peer running.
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
            {change.isPending && !updating && <p className="text-muted-foreground">Checking connection…</p>}
          </fieldset>
          {error && <div className="mt-3 flex w-full max-w-md flex-wrap items-center gap-2 wrap-anywhere" role="alert">
            <p className="text-destructive-foreground select-text">{String(error)}</p>
            {choices.isError && <Button variant="outline" onClick={() => void choices.refetch()}>Retry</Button>}
          </div>}
        </div>
      </div>
    </main>
  );
}

function Heading({ children }: { children: string }) {
  return <h1 className="text-2xl font-semibold tracking-tight">{children}</h1>;
}

function Confirm({
  connection,
  previous,
  save,
}: {
  connection: Connection;
  previous?: Connection | null;
  save: (item: Connection) => void;
}) {
  return (
    <>
      <p>Check the peer ID before saving or replacing this connection.</p>
      <dl className="space-y-2 rounded-lg border bg-muted/30 p-4 text-xs select-text">
        {previous && (
          <div>
            <dt className="text-muted-foreground">Previous peer ID</dt>
            <dd className="mt-1 font-mono break-all text-muted-foreground">{previous.peerId}</dd>
          </div>
        )}
        <div>
          <dt>{previous ? "New peer ID" : "Peer ID"}</dt>
          <dd className="mt-1 font-mono break-all">{connection.peerId}</dd>
        </div>
      </dl>
      <Button onClick={() => save(connection)}>{previous ? "Replace connection" : "Save and connect"}</Button>
    </>
  );
}

function Discover({
  update,
  remote,
  previous,
  setPreparing,
  save,
  remove,
}: Editor & {
  setPreparing: (busy: boolean) => void;
  save: (c: Connection) => void;
  remove: (fingerprint: string) => void;
}) {
  const [deleting, setDeleting] = useState(false);
  const [updating, setUpdating] = useState(!!update);
  const [alias, setAlias] = useState(previous?.target.ssh ?? "");
  const [folder, setFolder] = useState(previous?.target.data ?? "");
  const [search, setSearch] = useState(!remote);
  const [candidate, setCandidate] = useState<Connection | null>(null);
  const ssh = remote ? alias.trim() : null;
  const data = folder.trim() || null;
  const discovery = useQuery({
    queryKey: ["discover", ssh, data],
    queryFn: () => control.discover(ssh, data),
    enabled: search,
    networkMode: "always",
    gcTime: 0,
  });
  const peer = discovery.data;
  if (updating && ssh)
    return <RemoteUpdate ssh={ssh} back={() => setUpdating(false)} setPreparing={setPreparing} />;
  if (deleting) return <DeletePeer cancel={() => setDeleting(false)} remove={remove} />;
  if (candidate)
    return (
      <>
        <Heading>Confirm connection</Heading>
        {previous && <p className="text-muted-foreground">Replacing {name(previous.target)}</p>}
        <p className="font-medium">{name(candidate.target)}</p>
        <Confirm connection={candidate} previous={previous} save={save} />
        <Button variant="outline" onClick={() => setCandidate(null)}>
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
            if (search) void discovery.refetch();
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
            Data folder on remote computer (optional)
            <Input
              value={folder}
              onChange={(e) => {
                setSearch(false);
                setFolder(e.target.value);
              }}
              placeholder="Default data folder"
            />
          </label>
          <Button disabled={!ssh || discovery.isFetching}>Find peer</Button>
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
      {search &&
        (discovery.isFetching ? (
          <p>Looking for a peer…</p>
        ) : discovery.isError ? (
          <>
            <p role="alert" className="text-destructive-foreground select-text">
              {String(discovery.error)}
            </p>
            {remote && String(discovery.error).includes("Update owc") && (
              <p>Use a build matching this app. Keep older collections with the version that created them.</p>
            )}
            <Button variant="outline" onClick={() => void discovery.refetch()}>
              Retry
            </Button>
          </>
        ) : !peer ? (
          <p>No peer found on {ssh ?? "this computer"}. Go back to Welcome to start or join a network.</p>
        ) : (
          <div className="divide-y rounded-lg border">
            <button
              className="flex w-full items-center justify-between gap-3 px-4 py-3 text-left hover:bg-accent"
              onClick={() => setCandidate({ target: { ssh, data }, peerId: peer.peerId })}
            >
              <span className="min-w-0 font-medium">{peer.name ?? peer.networkId.slice(0, 12)}</span>
              <span className="shrink-0 text-xs text-muted-foreground">
                {peer.state === "incompatible"
                  ? "Different version"
                  : `Peer ${peer.state === "unresponsive" ? "not answering" : peer.state}`}
              </span>
            </button>
          </div>
        ))}
      {!remote && !discovery.isFetching && (peer || discovery.isError) && (
        <Button variant="ghost" onClick={() => setDeleting(true)}>
          Delete peer…
        </Button>
      )}
    </>
  );
}

function DeletePeer({ cancel, remove }: { cancel: () => void; remove: (fingerprint: string) => void }) {
  const review = useQuery({
    queryKey: ["review-delete"],
    queryFn: control.reviewDelete,
    networkMode: "always",
    retry: false,
    gcTime: 0,
  });
  const found = review.data;
  return (
    <>
      <Heading>Delete this peer?</Heading>
      {review.isError ? (
        <p role="alert" className="text-destructive-foreground select-text">
          {String(review.error)}
        </p>
      ) : review.isFetching ? (
        <p>Looking for a peer…</p>
      ) : !found ? (
        <p>No peer found on this computer.</p>
      ) : (
        <>
          <Replacing replaces={found} />
          <Button variant="destructive" onClick={() => remove(found.fingerprint)}>
            Delete peer
          </Button>
        </>
      )}
      <Button variant="outline" onClick={cancel}>
        Cancel
      </Button>
    </>
  );
}

function Recovery({
  target,
  status,
  state,
  retry,
  update,
  confirm,
}: Pick<Props, "status" | "state"> & {
  target: Target;
  retry: () => void;
  update: () => void;
  confirm: (c: Connection) => void;
}) {
  const run = useContext(RunPeerAction);
  if (state === "connecting") return <Heading>Checking the peer…</Heading>;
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
  if (state === "update-peer" && !target.ssh)
    return (
      <>
        <Heading>Update the peer</Heading>
        <Button onClick={update}>Update peer</Button>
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
          {!target.data ? (
            <p>Check the peer and any custom data folders before updating this installation.</p>
          ) : (
            <p>
              Stop the older peer on {target.ssh} and install a matching build of owc there. Keep older collections
              with the version that created them.
            </p>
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
          <p role="alert" className="text-destructive-foreground select-text">
            {String(status.error)}
          </p>
        </>
      )}
      <Button variant={state === "update-peer" && !target.data ? "outline" : "default"} onClick={retry}>Retry</Button>
    </>
  );
}
