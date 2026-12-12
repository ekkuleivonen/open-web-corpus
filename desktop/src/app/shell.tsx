import { useState } from "react";
import { RunPeerAction, type PeerAction } from "@/features/peers/peer-action";
import { Button } from "@/components/ui/button";
import { Outlet } from "@tanstack/react-router";
import { NewCrawlDialog } from "@/features/crawls/new-crawl-dialog";
import { useStatus } from "@/features/peers/queries";
import { StartPage } from "@/features/network/start-page";
import { connectionState } from "@/features/network/connection-state";
import { useChoices, useChangeConnection } from "@/features/network/queries";
import { control, type PeerStatus } from "@/lib/control";
import { MenuBar } from "./menu-bar";
import { MenuCommands } from "./menu-commands";
import { NetworkScope } from "./network-scope";
import { Sidebar } from "./sidebar";
import { StatusBar } from "./status-bar";

export function Shell() {
  const choices = useChoices();
  const status = useStatus();
  const change = useChangeConnection();
  const [action, setAction] = useState<PeerAction | null>(null);
  const current = choices.data;
  function run(next: PeerAction) {
    if (!current?.selected || change.isPending) return;
    setAction(next);
    change.mutate(() => control.peerAction(next, current.generation), { onSuccess: () => setAction(null) });
  }
  const state = connectionState(choices.data?.selected ?? null, status.data, status.error);
  return (
    <RunPeerAction.Provider value={run}>
      <NetworkScope />
      <MenuBar choices={current} state={state} blocked={!!action} />
      {action && current?.selected ? (
        <main className="flex h-screen items-center justify-center bg-background p-8 text-sm text-foreground">
          <div className="max-w-md space-y-4 wrap-anywhere" aria-live="polite">
            <p>{current.selected.ssh ?? "This computer"} · {current.selected.network}</p>
            {change.error ? (
              <>
                <p role="alert" className="select-text">{String(change.error)}</p>
                <Button onClick={() => change.mutate(() => control.selectConnection(current.selected), { onSuccess: () => setAction(null) })}>
                  Check peer state
                </Button>
              </>
            ) : (
              <h1 className="text-2xl font-semibold">{{ start: "Starting", stop: "Stopping", restart: "Restarting" }[action]} peer…</h1>
            )}
          </div>
        </main>
      ) : state === "workspace" && status.data?.peer ? (
        <Workspace key={status.data.generation} network={status.data.network} peer={status.data.peer} />
      ) : (
        <StartPage choices={choices} status={status} state={state} />
      )}
    </RunPeerAction.Provider>
  );
}

function Workspace({ network, peer }: { network: string; peer: PeerStatus }) {
  return (
    <div className="flex h-screen overflow-hidden text-foreground">
      <Sidebar />
      <main className="flex min-w-0 flex-1 flex-col bg-background">
        <Outlet />
        <StatusBar network={network} peer={peer} />
      </main>
      <MenuCommands />
      <NewCrawlDialog />
    </div>
  );
}
