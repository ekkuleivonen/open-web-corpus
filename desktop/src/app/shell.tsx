import { useEffect, useEffectEvent, useState } from "react";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { RunPeerAction, type PeerAction } from "@/features/peer/peer-action";
import { Button } from "@/components/ui/button";
import { AgentScreen } from "@/features/agent/agent-screen";
import { BrowseScreen } from "@/features/browse/browse-screen";
import { CrawlsScreen, CrawlView } from "@/features/crawls/crawls-screen";
import { NewCrawlDialog } from "@/features/crawls/new-crawl-dialog";
import { LogsScreen } from "@/features/logs/logs-screen";
import { NetworkScreen } from "@/features/network/network-screen";
import { PeerScreen } from "@/features/peer/peer-screen";
import { BrowserSandboxBanner } from "@/features/peer/browser-sandbox";
import { useStatus } from "@/features/peer/queries";
import { useFleetUpdateWatcher } from "@/features/update/use-app-update";
import { QueryScreen } from "@/features/query/query-screen";
import { ViewsScreen } from "@/features/views/views-screen";
import { Finish, Setup, type Completion } from "@/features/network/setup";
import { StartPage } from "@/features/network/start-page";
import { connectionState } from "@/features/network/connection-state";
import { useChoices, useChangeConnection } from "@/features/network/queries";
import { control, type BrowserCheck, type Scope } from "@/lib/control";
import { useStore } from "@/lib/store";
import { setupIntent, soloOnboarding } from "@/app/session";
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
          <Workspace
            scope={{ generation: status.data.generation, networkId: status.data.peer.networkId }}
            peer={status.data.peer}
            browser={status.data.peer.browser}
            saved={current?.saved.length ?? 0}
            finish={finish}
            disconnect={() => {
              setupIntent.set("welcome");
              change.mutate(() => control.selectConnection(null));
            }}
            key={`${status.data.generation}/${status.data.peer.networkId}`}
          />
        )
      ) : (
        <StartPage finish={finish} choices={choices} status={status} state={state} />
      )}
    </RunPeerAction.Provider>
  );
}

function Workspace({
  scope,
  peer,
  browser,
  saved,
  finish,
  disconnect,
}: {
  scope: Scope;
  peer: import("@/lib/control").PeerStatus;
  browser: BrowserCheck | null | undefined;
  saved: number;
  finish: (done: Completion) => void;
  disconnect: () => void;
}) {
  const onboarding = useStore(soloOnboarding);
  const isSolo = Boolean(peer.solo);
  const showOnboarding = isSolo && onboarding !== null;
  useEffect(() => {
    if (!isSolo && soloOnboarding.get() !== null) {
      soloOnboarding.set(null);
    }
  }, [isSolo]);
  useFleetUpdateWatcher(peer, scope);
  return (
    <ResearchProvider scope={scope} solo={isSolo} onOpenSoloOnboarding={() => soloOnboarding.set("welcome")}>
      {showOnboarding && (
        <Setup
          solo
          saved={saved}
          generation={scope.generation}
          initialPage={onboarding}
          cancel={() => soloOnboarding.set(null)}
          connect={() => {
            soloOnboarding.set(null);
            disconnect();
          }}
          remote={() => {
            soloOnboarding.set(null);
            disconnect();
          }}
          finish={(done) => {
            soloOnboarding.set(null);
            finish(done);
          }}
        />
      )}
      <div
        hidden={showOnboarding}
        className="flex h-screen flex-col overflow-hidden bg-background text-foreground"
      >
        <ResearchHeader />
        <div className="relative flex min-h-0 flex-1 overflow-hidden">
          <ResearchSidebar />
          <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            <BrowserSandboxBanner browser={browser} generation={scope.generation} />
            <CrawlView>
              <ResearchPanels />
            </CrawlView>
          </main>
        </div>
        <StatusBar />
        <MenuCommands scope={scope} />
        <RouteResearchBridge />
      </div>
    </ResearchProvider>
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
          ) : operationalView === "peer" ? (
            <PeerScreen />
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
    if (path === "/crawls" || path === "/peer" || path === "/logs" || path === "/network" || path === "/views") {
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
