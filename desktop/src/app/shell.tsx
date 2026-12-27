import { useEffect, useEffectEvent, useState } from "react";
import { useIsMutating } from "@tanstack/react-query";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { RunPeerAction, type PeerAction } from "@/features/peer/peer-action";
import { Button } from "@/components/ui/button";
import { DialogSuspension } from "@/components/ui/dialog";
import { AgentScreen } from "@/features/agent/agent-screen";
import { BrowseScreen } from "@/features/browse/browse-screen";
import { CrawlsScreen, CrawlView } from "@/features/crawls/crawls-screen";
import { NewCrawlDialog } from "@/features/crawls/new-crawl-dialog";
import { LogsScreen } from "@/features/logs/logs-screen";
import { NetworkScreen } from "@/features/network/network-screen";
import { LockedPage } from "@/features/peer/locked-page";
import { effectivePeerLock, peerReadiness } from "@/features/peer/peer-lock";
import { useStatus } from "@/features/peer/queries";
import { useFleetUpdateWatcher } from "@/features/update/use-app-update";
import { QueryScreen } from "@/features/query/query-screen";
import { ViewsScreen } from "@/features/views/views-screen";
import { MessagePage, WaitingPage } from "@/features/network/setup";
import { StartPage } from "@/features/network/start-page";
import { connectionState } from "@/features/network/connection-state";
import { replacingPeer, useChoices, useChangeConnection } from "@/features/network/queries";
import { control, type PeerStatus, type Scope } from "@/lib/control";
import { MenuBar } from "./menu-bar";
import { MenuCommands } from "./menu-commands";
import { NetworkScope } from "./network-scope";
import { ResearchProvider, useResearch } from "./research";
import { ResearchHeader } from "./research-header";
import { ResearchSidebar } from "./research-sidebar";
import type { OperationalView } from "./research-state";
import { StatusBar } from "./status-bar";

export function Shell() {
  const choices = useChoices();
  const status = useStatus();
  const change = useChangeConnection();
  const [action, setAction] = useState<PeerAction | null>(null);
  const current = choices.data;
  const replacing = useIsMutating({ mutationKey: replacingPeer }) > 0;
  function run(next: PeerAction) {
    if (!current?.selected || change.isPending) return;
    setAction(next);
    change.mutate(() => control.peerAction(next, current.generation), { onSuccess: () => setAction(null) });
  }
  const state = connectionState(choices.data?.selected ?? null, status.data, status.error);
  return (
    <RunPeerAction.Provider value={run}>
      <NetworkScope />
      <MenuBar state={state} />
      {action && current?.selected ? (
        change.error ? (
          <MessagePage>
            <p role="alert" className="text-destructive-foreground select-text">
              {String(change.error)}
            </p>
            <Button
              variant="outline"
              onClick={() =>
                change.mutate(() => control.selectConnection(current.selected!), {
                  onSuccess: () => setAction(null),
                })
              }
            >
              Check again
            </Button>
          </MessagePage>
        ) : (
          <WaitingPage>{{ start: "Starting", stop: "Stopping", restart: "Restarting" }[action]} OWC…</WaitingPage>
        )
      ) : (state === "workspace" || replacing) && status.data?.peer ? (
        <Workspace
          scope={{ generation: status.data.generation, networkId: status.data.peer.networkId }}
          peer={status.data.peer}
          network={status.data.network}
          key={`${status.data.generation}/${status.data.peer.networkId}`}
        />
      ) : (
        <StartPage choices={choices} status={status} state={state} />
      )}
    </RunPeerAction.Provider>
  );
}

export function Workspace({
  scope,
  peer,
  network,
}: {
  scope: Scope;
  peer: PeerStatus;
  network: string;
}) {
  useFleetUpdateWatcher(peer, scope);
  const lock = effectivePeerLock(peer);
  const readiness = peerReadiness(peer);
  const [everReady, setEverReady] = useState(readiness === "ready");
  useEffect(() => {
    if (readiness === "ready" && !everReady) setEverReady(true);
  }, [readiness, everReady]);
  const showWorkspace = everReady || readiness === "ready";
  const blocked = readiness !== "ready";

  return (
    <>
      {!blocked && <NewCrawlDialog />}
      {showWorkspace && (
        <DialogSuspension.Provider value={blocked}>
          <ResearchProvider scope={scope} suspended={blocked}>
            <div
              aria-hidden={blocked || undefined}
              inert={blocked || undefined}
              className="flex h-screen flex-col overflow-hidden bg-background text-foreground"
            >
              <ResearchHeader />
              <div className="relative flex min-h-0 flex-1 overflow-hidden">
                <ResearchSidebar />
                <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
                  <CrawlView>
                    <ResearchPanels />
                  </CrawlView>
                </main>
              </div>
              <StatusBar />
              {!blocked && <MenuCommands scope={scope} />}
              <RouteResearchBridge />
            </div>
          </ResearchProvider>
        </DialogSuspension.Provider>
      )}
      {readiness === "starting" && (
        <div className="fixed inset-0 z-[60] pointer-events-auto bg-background">
          <WaitingPage>Starting OWC…</WaitingPage>
        </div>
      )}
      {readiness === "locked" && lock && (
        <LockedPage
          lock={lock}
          peer={peer}
          browser={peer.browser}
          generation={scope.generation}
          network={network}
        />
      )}
    </>
  );
}

export function ResearchPanels() {
  const { researches, activeResearchId, operationalView } = useResearch();

  return (
    <>
      {researches.map((research) => {
        const researchActive = operationalView === null && research.id === activeResearchId;
        return (
          <div
            key={research.id}
            hidden={!researchActive}
            className="flex min-h-0 flex-1 flex-col overflow-hidden"
          >
            <BrowseScreen
              researchId={research.id}
              browse={research.browse}
              active={researchActive && research.view === "browse"}
            />
            <div
              id={`research-panel-${research.id}-sql`}
              role="tabpanel"
              hidden={!(researchActive && research.view === "sql")}
              className="flex min-h-0 flex-1 flex-col overflow-hidden"
            >
              <QueryScreen researchId={research.id} sqlState={research.sql} />
            </div>
            <AgentScreen
              researchId={research.id}
              tab={research.agent}
              active={researchActive && research.view === "agent"}
            />
          </div>
        );
      })}
      {operationalView !== null && (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {operationalView === "crawls" ? (
            <CrawlsScreen />
          ) : operationalView === "logs" ? (
            <LogsScreen />
          ) : operationalView === "views" ? (
            <ViewsScreen />
          ) : (
            <NetworkScreen />
          )}
        </div>
      )}
    </>
  );
}

function RouteResearchBridge() {
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const navigate = useNavigate();
  const { openOperational, setResearchView } = useResearch();

  const syncRoute = useEffectEvent((path: string) => {
    if (path === "/crawls" || path === "/logs" || path === "/network" || path === "/views") {
      openOperational(path.slice(1) as OperationalView);
      void navigate({ to: "/browse", replace: true });
    } else if (path === "/sql") {
      setResearchView("sql");
      void navigate({ to: "/browse", replace: true });
    } else if (path === "/agent") {
      setResearchView("agent");
      void navigate({ to: "/browse", replace: true });
    }
  });

  useEffect(() => {
    syncRoute(pathname);
  }, [pathname]);

  return null;
}
