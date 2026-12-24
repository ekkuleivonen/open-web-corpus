import { Mail } from "lucide-react";
import { type ReactNode, useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { autoOpen } from "@/app/session";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Problem } from "@/features/computers/parts";
import type { connectionState } from "@/features/network/connection-state";
import { useChangeConnection, type useChoices } from "@/features/network/queries";
import { DeletePeer, Heading, JoinNetwork, SetupPage } from "@/features/network/setup";
import { RunPeerAction } from "@/features/peer/peer-action";
import type { useStatus } from "@/features/peer/queries";
import { control, type Choices } from "@/lib/control";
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
  return choices.data.selected ? (
    <Trouble choices={choices.data} status={status} state={state} />
  ) : (
    <SetUp choices={choices.data} />
  );
}

function SetUp({ choices }: { choices: Choices }) {
  const [joining, join] = useState(false);
  const auto = useStore(autoOpen);
  const change = useChangeConnection();
  const { generation, saved } = choices;
  const here = saved.find(({ target }) => !target.ssh);
  const opened = useRef<number | null>(null);
  function start() {
    change.mutate(() => (here ? control.selectConnection(here.target) : control.quickStart(generation)), {
      onError: () => autoOpen.set(false),
    });
  }
  const startNow = useEffectEvent(start);
  useEffect(() => {
    if (!auto || opened.current === generation) return;
    opened.current = generation;
    startNow();
  }, [auto, generation]);

  if (auto || change.isPending)
    return (
      <SetupPage>
        <Waiting>{here ? "Opening…" : "Setting up this computer…"}</Waiting>
      </SetupPage>
    );
  if (joining)
    return (
      <SetupPage>
        <JoinNetwork generation={generation} leave={() => join(false)}>
          <Heading>Join a network</Heading>
        </JoinNetwork>
      </SetupPage>
    );
  return (
    <SetupPage>
      <Heading>OWC isn’t set up on this computer</Heading>
      <Problem error={change.error} />
      <div className="flex flex-wrap gap-2">
        <Button variant="outline" onClick={start}>
          Set it up
        </Button>
        <Button variant="ghost" onClick={() => join(true)}>
          <Mail />
          I have an invitation
        </Button>
      </div>
    </SetupPage>
  );
}

function Trouble({ choices, status, state }: Omit<Props, "choices"> & { choices: Choices }) {
  const run = useContext(RunPeerAction);
  const change = useChangeConnection();
  const [resetting, reset] = useState(false);
  const [updating, setUpdating] = useState(false);
  const { generation, saved } = choices;
  const here = saved.find(({ target }) => !target.ssh);
  const gone = state === "local-error" && String(status.error).includes("The peer id changed");

  if (updating || state === "connecting" || (change.isPending && !resetting))
    return (
      <SetupPage>
        <Waiting>{updating ? "Updating OWC…" : "Opening…"}</Waiting>
      </SetupPage>
    );
  if (resetting)
    return (
      <SetupPage>
        <Heading>Delete everything on this computer?</Heading>
        <DeletePeer close={() => reset(false)} />
      </SetupPage>
    );
  if (state === "confirm" && status.data?.confirm)
    return (
      <Stuck title="OWC was set up again on this computer" error={change.error}>
        <Button variant="outline" onClick={() => change.mutate(() => control.confirmConnection(status.data!.confirm!))}>
          Open it
        </Button>
      </Stuck>
    );
  if (gone)
    return (
      <Stuck title="OWC isn’t set up on this computer" error={change.error}>
        <Button
          variant="outline"
          onClick={() => {
            autoOpen.set(true);
            change.mutate(() => control.forgetConnection(here!));
          }}
        >
          Set it up
        </Button>
      </Stuck>
    );
  if (state === "local-stopped")
    return (
      <Stuck title="OWC is stopped" error={change.error}>
        <Button variant="outline" onClick={() => run("start")}>
          Start it
        </Button>
      </Stuck>
    );
  if (state === "update-app")
    return (
      <Stuck title="Update the app" error={null}>
        <p>OWC on this computer is newer than the app. Install the latest app, then open it again.</p>
      </Stuck>
    );
  if (state === "update-peer")
    return (
      <Stuck title="OWC needs an update" error={change.error}>
        <Button
          variant="outline"
          onClick={() => {
            setUpdating(true);
            change.mutate(() => control.peerAction("update", generation), { onSettled: () => setUpdating(false) });
          }}
        >
          Update it
        </Button>
      </Stuck>
    );
  return (
    <Stuck title="OWC isn’t answering" error={change.error ?? status.error}>
      <Button variant="outline" onClick={() => change.mutate(() => control.selectConnection(choices.selected!))}>
        Try again
      </Button>
      <Button variant="ghost" className="text-muted-foreground" onClick={() => reset(true)}>
        Delete everything…
      </Button>
    </Stuck>
  );
}

function Stuck({ title, error, children }: { title: string; error: unknown; children: ReactNode }) {
  return (
    <SetupPage>
      <Heading>{title}</Heading>
      <Problem error={error} />
      <div className="flex flex-wrap items-center gap-2">{children}</div>
    </SetupPage>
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
