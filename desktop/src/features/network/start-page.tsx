import { Mail, Plus } from "lucide-react";
import { useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { autoOpen } from "@/app/session";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import {
  ComputerLabel,
  computerName,
  computers,
  ConnectComputer,
  ForgetComputer,
  openComputer,
  sameComputer,
  thisComputer,
  useComputer,
} from "@/features/network/computers";
import type { connectionState } from "@/features/network/connection-state";
import { useChangeConnection, type useChoices } from "@/features/network/queries";
import { RemoteUpdate } from "@/features/network/remote-update";
import { DeletePeer, Heading, SetupFlow, SetupPage } from "@/features/network/setup";
import { RunPeerAction } from "@/features/peer/peer-action";
import type { useStatus } from "@/features/peer/queries";
import { control, type Choices, type Connection, type Target } from "@/lib/control";
import { useStore } from "@/lib/store";

type Props = {
  choices: ReturnType<typeof useChoices>;
  status: ReturnType<typeof useStatus>;
  state: ReturnType<typeof connectionState>;
};

export function StartPage({ choices, status, state }: Props) {
  if (!choices.data)
    return (
      <SetupPage>
        {choices.error ? (
          <>
            <Heading>Couldn’t read your computers</Heading>
            <Problem error={choices.error} />
            <Button variant="outline" onClick={() => void choices.refetch()}>
              Try again
            </Button>
          </>
        ) : (
          <Waiting>Opening…</Waiting>
        )}
      </SetupPage>
    );
  const { selected } = choices.data;
  return selected ? (
    <Selected choices={choices.data} selected={selected} status={status} state={state} />
  ) : (
    <Choose choices={choices.data} />
  );
}

function Choose({ choices }: { choices: Choices }) {
  const [page, open] = useState<"join" | "delete" | "connect" | null>(null);
  const auto = useStore(autoOpen);
  const change = useChangeConnection();
  const { generation, saved } = choices;
  const here = saved.some(({ target }) => sameComputer(target, thisComputer));
  const opening = auto && (here || !saved.length);
  const local = useComputer(thisComputer, !opening);
  const opened = useRef<number | null>(null);
  function start(target: Target) {
    change.mutate(() => openComputer(choices, target), { onError: () => autoOpen.set(false) });
  }
  const startHere = useEffectEvent(() => start(thisComputer));
  useEffect(() => {
    if (!opening || opened.current === generation) return;
    opened.current = generation;
    startHere();
  }, [opening, generation]);

  if (opening || change.isPending)
    return (
      <SetupPage>
        <Waiting>{here ? "Opening…" : "Setting up this computer…"}</Waiting>
      </SetupPage>
    );
  if (page === "join")
    return (
      <SetupPage>
        <SetupFlow page="join" generation={generation} leave={() => open(null)}>
          <Heading>Join a network</Heading>
        </SetupFlow>
      </SetupPage>
    );
  if (page === "delete")
    return (
      <SetupPage>
        <Heading>Delete this computer’s peer?</Heading>
        <DeletePeer generation={generation} close={() => open(null)} />
      </SetupPage>
    );
  return (
    <SetupPage>
      <Heading>Choose a computer</Heading>
      <Computers choices={choices} open={start} />
      <Problem error={change.error} />
      <div className="flex flex-col items-start">
        <Button variant="ghost" onClick={() => open("connect")}>
          <Plus />
          Connect to a computer over SSH…
        </Button>
        <Button variant="ghost" onClick={() => open("join")}>
          <Mail />
          Join a network with an invitation…
        </Button>
        {(local.data || local.isError) && (
          <Button variant="ghost" className="text-muted-foreground" onClick={() => open("delete")}>
            Delete this computer’s peer…
          </Button>
        )}
      </div>
      {page === "connect" && <ConnectComputer saved={saved} close={() => open(null)} />}
    </SetupPage>
  );
}

function Selected({
  choices,
  selected,
  status,
  state,
}: Pick<Props, "status" | "state"> & { choices: Choices; selected: Target }) {
  const run = useContext(RunPeerAction);
  const change = useChangeConnection();
  const [page, open] = useState<"update" | "delete" | "forget" | null>(null);
  const [updating, setUpdating] = useState(false);
  const { generation, saved } = choices;
  const connection = saved.find(({ target }) => sameComputer(target, selected));
  const local = useComputer(thisComputer, !selected.ssh && state === "local-error");
  const missing = !selected.ssh && state === "local-error" && local.data === null;
  const others = computers(choices).filter((target) => !sameComputer(target, selected));
  const connecting = state === "connecting";

  if (updating)
    return (
      <SetupPage>
        <Waiting>Updating the peer…</Waiting>
      </SetupPage>
    );
  if (page === "delete")
    return (
      <SetupPage>
        <Heading>Delete this computer’s peer?</Heading>
        <DeletePeer generation={generation} close={() => open(null)} />
      </SetupPage>
    );
  if (page === "update")
    return (
      <SetupPage>
        <RemoteUpdate ssh={selected.ssh!} back={() => open(null)} setPreparing={() => {}} />
      </SetupPage>
    );
  return (
    <SetupPage>
      {connecting ? (
        <Waiting>{selected.ssh ? `Connecting to ${computerName(selected)}…` : "Opening…"}</Waiting>
      ) : (
        <>
          {state !== "ssh-error" && <p className="text-muted-foreground">{computerName(selected)}</p>}
          {state === "confirm" && status.data?.confirm ? (
            <Confirm
              found={status.data.confirm}
              previous={connection?.peerId}
              save={(found) => change.mutate(() => control.confirmConnection(found))}
            />
          ) : missing ? (
            <>
              <Heading>No peer on this computer</Heading>
              <Button
                variant="outline"
                onClick={() => {
                  autoOpen.set(true);
                  change.mutate(() => control.forgetConnection(connection!));
                }}
              >
                Set up this computer
              </Button>
            </>
          ) : state === "local-stopped" || state === "remote-stopped" ? (
            <>
              <Heading>Peer stopped</Heading>
              <Button variant="outline" onClick={() => run("start")}>
                Start peer
              </Button>
            </>
          ) : state === "update-app" ? (
            <>
              <Heading>Update the desktop app</Heading>
              <p>This peer is newer than the app. Install the latest Open Web Corpus app here, then reopen it.</p>
            </>
          ) : state === "update-peer" ? (
            <>
              <Heading>Update the peer</Heading>
              {selected.data ? (
                <p>
                  Stop the older peer on {selected.ssh} and install a matching build of owc there. Keep older
                  collections with the version that created them.
                </p>
              ) : (
                <Button
                  variant="outline"
                  onClick={() => {
                    if (selected.ssh) return open("update");
                    setUpdating(true);
                    change.mutate(() => control.peerAction("update", generation), {
                      onSettled: () => setUpdating(false),
                    });
                  }}
                >
                  {selected.ssh ? "Update remote owc…" : "Update peer"}
                </Button>
              )}
            </>
          ) : (
            <>
              <Heading>{state === "ssh-error" ? `Can’t reach ${selected.ssh}` : "Peer not answering"}</Heading>
              {state === "ssh-error" && <p>Its peer may still be running. Check that it’s on and that SSH works.</p>}
              <Problem error={status.error} />
              <Button variant="outline" onClick={() => change.mutate(() => control.selectConnection(selected))}>
                Try again
              </Button>
            </>
          )}
        </>
      )}
      <Problem error={change.error} />
      {others.length > 0 && (selected.ssh || !connecting) && (
        <section className="space-y-2 pt-6">
          <h2 className="text-xs text-muted-foreground">Your other computers</h2>
          <Computers
            choices={choices}
            targets={others}
            disabled={change.isPending}
            open={(target) => change.mutate(() => openComputer(choices, target))}
          />
        </section>
      )}
      {!connecting && !missing && (
        <Button
          variant="ghost"
          className="-ml-3 text-muted-foreground"
          disabled={change.isPending}
          onClick={() => open(selected.ssh ? "forget" : "delete")}
        >
          {selected.ssh ? `Forget ${computerName(selected)}…` : "Delete this computer’s peer…"}
        </Button>
      )}
      {page === "forget" && connection && <ForgetComputer connection={connection} close={() => open(null)} />}
    </SetupPage>
  );
}

function Computers({
  choices,
  targets = computers(choices),
  disabled,
  open,
}: {
  choices: Choices;
  targets?: Target[];
  disabled?: boolean;
  open: (target: Target) => void;
}) {
  return (
    <ul className="space-y-2">
      {targets.map((target) => (
        <li key={computerName(target)}>
          <Button
            variant="outline"
            className="h-auto w-full justify-start gap-3 px-4 py-3 text-left"
            disabled={disabled}
            onClick={() => open(target)}
          >
            <ComputerLabel target={target} />
          </Button>
        </li>
      ))}
    </ul>
  );
}

function Confirm({
  found,
  previous,
  save,
}: {
  found: Connection;
  previous?: string;
  save: (found: Connection) => void;
}) {
  return (
    <>
      <Heading>This is a different peer</Heading>
      <p>Its peer ID isn’t the one you saved. That’s expected if you reinstalled it or replaced its data.</p>
      <dl className="space-y-2 rounded-lg border bg-muted/30 p-4 text-xs select-text">
        {previous && (
          <div>
            <dt className="text-muted-foreground">Saved peer ID</dt>
            <dd className="mt-1 font-mono break-all text-muted-foreground">{previous}</dd>
          </div>
        )}
        <div>
          <dt>New peer ID</dt>
          <dd className="mt-1 font-mono break-all">{found.peerId}</dd>
        </div>
      </dl>
      <Button variant="outline" onClick={() => save(found)}>
        Use this peer
      </Button>
    </>
  );
}

function Problem({ error }: { error: unknown }) {
  if (!error) return null;
  return (
    <p role="alert" className="text-destructive-foreground select-text">
      {String(error)}
    </p>
  );
}

function Waiting({ children }: { children: string }) {
  return (
    <div className="flex flex-col items-center gap-4 pt-[14vh] text-center" role="status">
      <LoadingTiles />
      <h1 className="text-lg font-semibold tracking-tight">{children}</h1>
    </div>
  );
}
