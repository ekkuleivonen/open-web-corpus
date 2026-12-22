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
import { Finish, type Completion } from "@/features/network/setup";
import { StartPage } from "@/features/network/start-page";
import { connectionState } from "@/features/network/connection-state";
import { useChoices, useChangeConnection } from "@/features/network/queries";
import { control, type BrowserCheck, type Scope } from "@/lib/control";
import { TabStrip } from "./tab-strip";
import { MenuBar } from "./menu-bar";
import { MenuCommands } from "./menu-commands";
import { NetworkScope } from "./network-scope";
import { StatusBar } from "./status-bar";
import { TabsProvider, useTabs } from "./tabs";
import type { UtilityView } from "./tabs-state";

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
}: {
  scope: Scope;
  peer: import("@/lib/control").PeerStatus;
  browser: BrowserCheck | null | undefined;
}) {
  useFleetUpdateWatcher(peer, scope);
  return (
    <TabsProvider scope={scope}>
      <div className="flex h-screen flex-col overflow-hidden bg-background text-foreground">
        <TabStrip />
        <main className="flex min-h-0 flex-1 flex-col">
          <BrowserSandboxBanner browser={browser} generation={scope.generation} />
          <CrawlView>
            <TabPanels />
          </CrawlView>
          <StatusBar />
        </main>
        <MenuCommands scope={scope} />
        <RouteTabBridge />
      </div>
    </TabsProvider>
  );
}

function TabPanels() {
  const {
    tabs,
    activeId,
    convertSqlTabToBrowse,
    convertSqlTabToAgent,
    setSqlText,
    runSql,
    cancelSql,
    clearSql,
    toggleSqlInspector,
  } = useTabs();

  return (
    <>
      {tabs.map((tab) => {
        const active = tab.id === activeId;
        if (tab.kind === "browse") {
          return <BrowseScreen key={tab.id} tab={tab} active={active} />;
        }
        if (tab.kind === "sql") {
          return (
            <div key={tab.id} hidden={!active} className="flex min-h-0 flex-1 flex-col">
              <QueryScreen
                tab={tab}
                onSqlChange={(sql) => setSqlText(tab.id, sql)}
                onRun={() => runSql(tab.id)}
                onCancel={() => cancelSql(tab.id)}
                onClear={() => clearSql(tab.id)}
                onToggleInspector={() => toggleSqlInspector(tab.id)}
                onSwitchToBrowse={() => convertSqlTabToBrowse(tab.id)}
                onSwitchToAgent={() => convertSqlTabToAgent(tab.id)}
              />
            </div>
          );
        }
        if (tab.kind === "agent") {
          return <AgentScreen key={tab.id} tab={tab} active={active} />;
        }
        return (
          <div key={tab.id} hidden={!active} className="flex min-h-0 flex-1 flex-col">
            {tab.view === "crawls" ? (
              <CrawlsScreen />
            ) : tab.view === "peer" ? (
              <PeerScreen />
            ) : tab.view === "logs" ? (
              <LogsScreen />
            ) : tab.view === "views" ? (
              <ViewsScreen />
            ) : (
              <NetworkScreen />
            )}
          </div>
        );
      })}
    </>
  );
}

function RouteTabBridge() {
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const navigate = useNavigate();
  const { openUtilityTab, focusOrOpenSqlTab, focusOrOpenAgentTab } = useTabs();

  const syncRoute = useEffectEvent((path: string) => {
    if (path === "/crawls" || path === "/peer" || path === "/logs" || path === "/network" || path === "/views") {
      openUtilityTab(path.slice(1) as UtilityView);
      void navigate({ to: "/browse", replace: true });
    } else if (path === "/sql") {
      focusOrOpenSqlTab();
      void navigate({ to: "/browse", replace: true });
    } else if (path === "/agent") {
      focusOrOpenAgentTab();
      void navigate({ to: "/browse", replace: true });
    }
  });

  useEffect(() => {
    syncRoute(pathname);
  }, [pathname]);

  return null;
}
