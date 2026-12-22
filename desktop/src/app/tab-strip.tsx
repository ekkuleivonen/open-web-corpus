import {
  Check,
  Compass,
  Globe,
  Layers,
  Menu,
  Plus,
  ScrollText,
  Search,
  Server,
  SquareTerminal,
  Waypoints,
  Workflow,
  X,
} from "lucide-react";
import { Fragment, type KeyboardEvent, useEffect, useRef, useState } from "react";
import { cn } from "cn";
import { openNewCrawl } from "@/app/session";
import { useTabs } from "@/app/tabs";
import { type UtilityView, type WorkspaceTab, tabElementId, tabTitle } from "@/app/tabs-state";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuShortcut,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { hasPendingApproval, hasWatchedCrawl } from "@/features/agent/state";
import { useStatus } from "@/features/peer/queries";
import { shortcut } from "@/lib/native";
import { count } from "@/lib/text";

function TabIcon({ tab }: { tab: WorkspaceTab }) {
  if (tab.kind === "sql") {
    if (tab.run.status === "running") {
      return <LoadingTiles />;
    }
    return <SquareTerminal className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.kind === "agent") {
    if (tab.sessionStatus === "starting" || tab.sessionStatus === "streaming") {
      return <LoadingTiles />;
    }
    return <AgentIcon className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.kind === "utility") {
    if (tab.view === "crawls") return <Workflow className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "peer") return <Server className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "logs") return <ScrollText className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "views") return <Layers className="size-3.5 shrink-0" aria-hidden="true" />;
    return <Waypoints className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.loading) {
    return <LoadingTiles />;
  }
  if (tab.view.kind === "page" || tab.view.kind === "uncaptured") {
    return <Globe className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.view.kind === "results") {
    return <Search className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  return <Compass className="size-3.5 shrink-0" aria-hidden="true" />;
}

export function TabStrip() {
  const {
    scope,
    tabs,
    activeId,
    active,
    selectTab,
    closeTab,
    openBrowseTab,
    openSqlTab,
    openAgentTab,
    openUtilityTab,
  } = useTabs();
  const status = useStatus();
  const activeCrawls = status.data?.peer?.activeCrawls ?? 0;
  const activeUtility: UtilityView | null = active.kind === "utility" ? active.view : null;
  const menuLabel = activeCrawls > 0 ? `Menu (${count(activeCrawls, "crawl")} running)` : "Menu";

  const [newTabMenuOpen, setNewTabMenuOpen] = useState(false);
  const stripRef = useRef<HTMLDivElement | null>(null);
  const tabRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const restoreFocusRef = useRef(false);

  useEffect(() => {
    const activeEl = tabRefs.current.get(activeId);
    activeEl?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    if (restoreFocusRef.current) {
      restoreFocusRef.current = false;
      activeEl?.focus();
    }
  }, [activeId, tabs.length]);

  function handleClose(id: string) {
    if (stripRef.current?.contains(document.activeElement)) {
      restoreFocusRef.current = true;
    }
    closeTab(id);
  }

  function handleListKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const focusedIndex = tabs.findIndex((tab) => tabRefs.current.get(tab.id) === document.activeElement);
    const currentIndex = focusedIndex >= 0 ? focusedIndex : tabs.findIndex((tab) => tab.id === activeId);
    if (currentIndex < 0) return;

    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") {
      nextIndex = (currentIndex + 1) % tabs.length;
    } else if (event.key === "ArrowLeft") {
      nextIndex = (currentIndex - 1 + tabs.length) % tabs.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = tabs.length - 1;
    }
    if (nextIndex === null) return;

    event.preventDefault();
    const target = tabs[nextIndex];
    selectTab(target.id);
    tabRefs.current.get(target.id)?.focus();
  }

  return (
    <header
      data-tauri-drag-region
      className="flex h-10 shrink-0 items-center gap-1.5 border-b bg-sidebar px-2.5 mac:pl-22"
    >
      <div
        ref={stripRef}
        role="tablist"
        aria-label="Workspace tabs"
        data-tauri-drag-region
        onKeyDown={handleListKeyDown}
        className="flex h-full min-w-0 flex-1 items-center gap-0.5 overflow-x-auto overflow-y-hidden px-0.5"
      >
        {tabs.map((tab, index) => {
          const isActive = tab.id === activeId;
          const prevActive = index > 0 && tabs[index - 1].id === activeId;
          const title = tabTitle(tab);
          const hasInactiveSqlError = tab.kind === "sql" && tab.run.status === "failed" && !isActive;
          const hasInactiveApproval = tab.kind === "agent" && hasPendingApproval(tab) && !isActive;
          const hasInactiveUnreadWakeup =
            tab.kind === "agent" && !hasInactiveApproval && tab.unreadWakeup && !isActive;
          const hasInactiveWatchedCrawl =
            tab.kind === "agent" && !hasInactiveApproval && !hasInactiveUnreadWakeup && hasWatchedCrawl(tab) && !isActive;

          return (
            <Fragment key={tab.id}>
              {index > 0 && (
                <span
                  aria-hidden="true"
                  className={cn("h-3.5 w-px shrink-0 bg-border/75", (isActive || prevActive) && "opacity-0")}
                />
              )}
              <div
                ref={(node) => {
                  if (node) {
                    tabRefs.current.set(tab.id, node);
                  } else {
                    tabRefs.current.delete(tab.id);
                  }
                }}
                id={tabElementId(tab.id)}
                role="tab"
                tabIndex={isActive ? 0 : -1}
                aria-selected={isActive}
                title={title}
                onClick={() => selectTab(tab.id)}
                onAuxClick={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    handleClose(tab.id);
                  }
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    selectTab(tab.id);
                  }
                }}
                className={cn(
                  "group flex h-7 min-w-28 max-w-56 flex-1 cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-xs transition-colors",
                  isActive
                    ? "bg-background font-medium text-foreground shadow-xs dark:bg-selected"
                    : "text-muted-foreground hover:bg-sidebar-row-hover hover:text-foreground",
                )}
              >
                <TabIcon tab={tab} />
                <span className="min-w-0 flex-1 truncate">{title}</span>
                {hasInactiveSqlError && (
                  <span
                    aria-label="Query failed"
                    title="Query failed"
                    className="size-1.5 shrink-0 rounded-full bg-destructive"
                  />
                )}
                {hasInactiveApproval && (
                  <span
                    aria-label="Approval needed"
                    title="Approval needed"
                    className="size-1.5 shrink-0 rounded-full bg-warning"
                  />
                )}
                {hasInactiveUnreadWakeup && (
                  <span
                    aria-label="Crawl continuation finished"
                    title="Crawl continuation finished"
                    className="size-1.5 shrink-0 rounded-full bg-success"
                  />
                )}
                {hasInactiveWatchedCrawl && (
                  <span
                    aria-label="Watching crawl"
                    title="Watching crawl"
                    className="size-1.5 shrink-0 rounded-full bg-info"
                  />
                )}
                <button
                  type="button"
                  tabIndex={-1}
                  aria-label={`Close ${title}`}
                  title={`Close ${title}`}
                  onClick={(event) => {
                    event.stopPropagation();
                    handleClose(tab.id);
                  }}
                  className={cn(
                    "flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-opacity hover:bg-foreground/10 hover:text-foreground",
                    isActive
                      ? "opacity-75 hover:opacity-100"
                      : "opacity-0 group-hover:opacity-75 group-focus-within:opacity-75 hover:opacity-100",
                  )}
                >
                  <X className="size-3" />
                </button>
              </div>
            </Fragment>
          );
        })}
      </div>

      <div data-tauri-drag-region className="flex shrink-0 items-center gap-1">
        <DropdownMenu open={newTabMenuOpen} onOpenChange={setNewTabMenuOpen}>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label="New tab"
              title={`New tab (${shortcut("T")}) — right-click to pick kind`}
              className="text-sidebar-foreground hover:bg-sidebar-row-hover"
              onPointerDown={(event) => {
                if (event.button === 0) {
                  event.preventDefault();
                }
              }}
              onClick={(event) => {
                event.preventDefault();
                setNewTabMenuOpen(false);
                openBrowseTab();
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  setNewTabMenuOpen(false);
                  openBrowseTab();
                } else if (event.key === "ArrowDown" || (event.shiftKey && event.key === "F10")) {
                  event.preventDefault();
                  setNewTabMenuOpen(true);
                }
              }}
              onContextMenu={(event) => {
                event.preventDefault();
                setNewTabMenuOpen(true);
              }}
            >
              <Plus />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="min-w-48">
            <DropdownMenuItem
              onSelect={() => {
                setNewTabMenuOpen(false);
                openBrowseTab();
              }}
            >
              <Compass />
              New Browse tab
              <DropdownMenuShortcut>{shortcut("T")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => {
                setNewTabMenuOpen(false);
                openSqlTab();
              }}
            >
              <SquareTerminal />
              New SQL tab
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => {
                setNewTabMenuOpen(false);
                openAgentTab();
              }}
            >
              <AgentIcon />
              New Agent tab
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={menuLabel}
              title={menuLabel}
              className="relative text-sidebar-foreground hover:bg-sidebar-row-hover"
            >
              <Menu />
              {activeCrawls > 0 && (
                <span
                  aria-hidden="true"
                  className="absolute top-1 right-1 size-1.5 rounded-full bg-info"
                />
              )}
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="min-w-56">
            <DropdownMenuItem
              onSelect={() => openUtilityTab("crawls")}
              aria-current={activeUtility === "crawls" ? "page" : undefined}
              className={activeUtility === "crawls" ? "font-medium" : undefined}
            >
              <Workflow />
              Crawls
              {activeCrawls > 0 && (
                <span className="rounded-full bg-info/15 px-1.5 py-0.5 text-[11px] font-medium text-info-foreground tabular-nums">
                  {activeCrawls}
                </span>
              )}
              {activeUtility === "crawls" && <Check className="size-3.5 text-foreground" aria-hidden="true" />}
              <DropdownMenuShortcut>{shortcut("4")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => openUtilityTab("peer")}
              aria-current={activeUtility === "peer" ? "page" : undefined}
              className={activeUtility === "peer" ? "font-medium" : undefined}
            >
              <Server />
              My fleet
              {activeUtility === "peer" && <Check className="size-3.5 text-foreground" aria-hidden="true" />}
              <DropdownMenuShortcut>{shortcut("5")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => openUtilityTab("logs")}
              aria-current={activeUtility === "logs" ? "page" : undefined}
              className={activeUtility === "logs" ? "font-medium" : undefined}
            >
              <ScrollText />
              Logs
              {activeUtility === "logs" && <Check className="size-3.5 text-foreground" aria-hidden="true" />}
              <DropdownMenuShortcut>{shortcut("6")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => openUtilityTab("network")}
              aria-current={activeUtility === "network" ? "page" : undefined}
              className={activeUtility === "network" ? "font-medium" : undefined}
            >
              <Waypoints />
              Network
              {activeUtility === "network" && <Check className="size-3.5 text-foreground" aria-hidden="true" />}
              <DropdownMenuShortcut>{shortcut("7")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => openUtilityTab("views")}
              aria-current={activeUtility === "views" ? "page" : undefined}
              className={activeUtility === "views" ? "font-medium" : undefined}
            >
              <Layers />
              Views
              {activeUtility === "views" && <Check className="size-3.5 text-foreground" aria-hidden="true" />}
              <DropdownMenuShortcut>{shortcut("8")}</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => openNewCrawl(scope)}>
              <Plus />
              New crawl request…
              <DropdownMenuShortcut>{shortcut("N")}</DropdownMenuShortcut>
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </header>
  );
}
