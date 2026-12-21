import { useState } from "react";
import { RunPeerAction, type PeerAction } from "@/features/peer/peer-action";
import { Button } from "@/components/ui/button";
import { Outlet } from "@tanstack/react-router";
import { BrowseProvider } from "@/features/browse/browse-context";
import { BrowseScreen } from "@/features/browse/browse-screen";
import { CrawlView } from "@/features/crawls/crawls-screen";
import { NewCrawlDialog } from "@/features/crawls/new-crawl-dialog";
import { useStatus } from "@/features/peer/queries";
import { Finish, type Completion } from "@/features/network/setup";
import { StartPage } from "@/features/network/start-page";
import { connectionState } from "@/features/network/connection-state";
import { useChoices, useChangeConnection } from "@/features/network/queries";
import { control, type Scope } from "@/lib/control";
import { BrowserBar } from "./browser-bar";
import { MenuBar } from "./menu-bar";
import { MenuCommands } from "./menu-commands";
import { NetworkScope } from "./network-scope";
import { StatusBar } from "./status-bar";

export function Shell() {
  const choices = useChoices();
  const status = useStatus();
  const change = useChangeConnection();
  const [action, setAction] = useState<PeerAction | null>(null);
  const current = choices.data;
  const [completion, finish] = useState<Completion | null>(null);
  function run(next: PeerAction) {
    if (!current?.selected || change.isPending) return;
    setAction(next);
    change.mutate(() => control.peerAction(next, current.generation), { onSuccess: () => setAction(null) });
  }
  const state = connectionState(choices.data?.selected ?? null, status.data, status.error);
  return (
    <RunPeerAction.Provider value={run}>
      <NetworkScope />
      <NewCrawlDialog />
      <MenuBar choices={current} state={state} blocked={!!action} />
      {action && current?.selected ? (
        <main className="flex h-screen overflow-y-auto bg-background p-8 text-sm text-foreground">
          <div className="m-auto max-w-md space-y-4 wrap-anywhere" aria-live="polite">
            <p>{current.selected.ssh ?? "This computer"}</p>
            {change.error ? (
              <>
                <p role="alert" className="text-destructive-foreground select-text">
                  {String(change.error)}
                </p>
                <Button
                  onClick={() =>
                    change.mutate(() => control.selectConnection(current.selected), {
                      onSuccess: () => setAction(null),
                    })
                  }
                >
                  Check peer state
                </Button>
              </>
            ) : (
              <h1 className="text-2xl font-semibold">
                {{ start: "Starting", stop: "Stopping", restart: "Restarting" }[action]} peer…
              </h1>
            )}
          </div>
        </main>
      ) : state === "workspace" && status.data?.peer ? (
        completion?.generation === status.data.generation ? (
          <Finish status={status.data} action={completion.action} done={() => finish(null)} />
        ) : (
          <Workspace scope={{ generation: status.data.generation, networkId: status.data.peer.networkId }} key={`${status.data.generation}/${status.data.peer.networkId}`} />
        )
      ) : (
        <StartPage finish={finish} choices={choices} status={status} state={state} />
      )}
    </RunPeerAction.Provider>
  );
}

function Workspace({ scope }: { scope: Scope }) {
  return (
    <BrowseProvider scope={scope}>
      <div className="flex h-screen flex-col overflow-hidden bg-background text-foreground">
        <BrowserBar />
        <main className="flex min-h-0 flex-1 flex-col">
          <BrowseScreen />
          <CrawlView>
            <Outlet />
          </CrawlView>
          <StatusBar />
        </main>
        <MenuCommands scope={scope} />
      </div>
    </BrowseProvider>
  );
}
