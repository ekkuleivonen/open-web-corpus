import { useQuery } from "@tanstack/react-query";
import { Mail } from "lucide-react";
import { type ReactNode, useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { autoOpen } from "@/app/session";
import { Button } from "@/components/ui/button";
import { Problem } from "@/features/computers/parts";
import type { connectionState } from "@/features/network/connection-state";
import { useChangeConnection, type useChoices } from "@/features/network/queries";
import { DeletePeer, FinishDeletion, Heading, JoinNetwork, MessagePage, SetupPage, WaitingPage } from "@/features/network/setup";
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
    return choices.error ? (
      <Stuck title="Couldn’t read your computers" error={choices.error}>
        <Button variant="outline" onClick={() => void choices.refetch()}>
          Try again
        </Button>
      </Stuck>
    ) : (
      <WaitingPage>Opening…</WaitingPage>
    );
  return choices.data.selected ? (
    <Trouble choices={choices.data} status={status} state={state} />
  ) : (
    <SetUp choices={choices.data} />
  );
}

function CheckDeletion({ children, generation }: { children: ReactNode; generation: number }) {
  const review = useQuery({
    queryKey: ["review-delete", generation],
    queryFn: control.reviewDelete,
    networkMode: "always",
    retry: false,
    gcTime: 0,
  });
  if (review.isPending) return <WaitingPage>Checking this computer…</WaitingPage>;
  if (!review.data?.interrupted) return children;
  return (
    <MessagePage>
      <Heading>Deletion interrupted</Heading>
      <FinishDeletion review={review.data} />
      <Button variant="outline" onClick={() => void review.refetch()}>Check again</Button>
    </MessagePage>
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
    return <WaitingPage>{here ? "Opening…" : "Setting up this computer…"}</WaitingPage>;
  if (joining)
    return (
      <SetupPage>
        <JoinNetwork generation={generation} leave={() => join(false)}>
          <Heading>Join a network</Heading>
        </JoinNetwork>
      </SetupPage>
    );
  const setup = (
    <Stuck title="OWC isn’t set up on this computer" error={change.error}>
      <Button variant="outline" onClick={start}>
        Set it up
      </Button>
      <Button variant="ghost" onClick={() => join(true)}>
        <Mail />
        I have an invitation
      </Button>
    </Stuck>
  );
  return change.error ? <CheckDeletion generation={generation}>{setup}</CheckDeletion> : setup;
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
    return <WaitingPage>{updating ? "Updating OWC…" : "Opening…"}</WaitingPage>;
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
  if (state === "local-stopped") {
    const stopped = (
      <Stuck title="OWC is stopped" error={change.error}>
        <Button variant="outline" onClick={() => run("start")}>
          Start it
        </Button>
      </Stuck>
    );
    return choices.selected?.ssh ? stopped : <CheckDeletion generation={generation}>{stopped}</CheckDeletion>;
  }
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
    <MessagePage>
      <Heading>{title}</Heading>
      <Problem error={error} />
      <div className="flex flex-wrap items-center justify-center gap-2">{children}</div>
    </MessagePage>
  );
}
