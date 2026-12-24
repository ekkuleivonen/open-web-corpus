import {
  Layers,
  Lock,
  Pin,
  PinOff,
  Plus,
  ScrollText,
  Server,
  Waypoints,
  Workflow,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { cn } from "cn";
import { useResearch } from "@/app/research";
import {
  type OperationalView,
  type Research,
  researchElementId,
  researchSubtitle,
  researchTitle,
} from "@/app/research-state";
import { openNewCrawl } from "@/app/session";
import { OwcLogo } from "@/components/brand/owc-logo";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { hasPendingApproval, hasWatchedCrawl } from "@/features/agent/state";
import { useStatus } from "@/features/peer/queries";
import { shortcut, showContextMenu } from "@/lib/native";

const HOVER_CLOSE_DELAY_MS = 220;

const OPERATIONAL_ITEMS: readonly {
  view: OperationalView;
  label: string;
  key: string;
  icon: typeof Workflow;
}[] = [
  { view: "crawls", label: "Crawls", key: "4", icon: Workflow },
  { view: "views", label: "Views", key: "8", icon: Layers },
  { view: "peer", label: "My fleet", key: "5", icon: Server },
  { view: "logs", label: "Logs", key: "6", icon: ScrollText },
  { view: "network", label: "Network", key: "7", icon: Waypoints },
];

function ResearchStatusIndicator({ research, isActive }: { research: Research; isActive: boolean }) {
  const agentBusy =
    research.agent.sessionStatus === "starting" || research.agent.sessionStatus === "streaming";
  const sqlBusy = research.sql.run.status === "running";
  if (agentBusy || sqlBusy || research.browse.loading) {
    return <LoadingTiles />;
  }
  if (hasPendingApproval(research.agent)) {
    return (
      <span
        aria-label="Approval needed"
        title="Approval needed"
        className="size-1.5 shrink-0 rounded-full bg-warning"
      />
    );
  }
  if (research.agent.unreadWakeup) {
    return (
      <span
        aria-label="Crawl continuation finished"
        title="Crawl continuation finished"
        className="size-1.5 shrink-0 rounded-full bg-success"
      />
    );
  }
  if (hasWatchedCrawl(research.agent)) {
    return (
      <span
        aria-label="Watching crawl"
        title="Watching crawl"
        className="size-1.5 shrink-0 rounded-full bg-info"
      />
    );
  }
  if (research.sql.run.status === "failed" && !isActive) {
    return (
      <span
        aria-label="Query failed"
        title="Query failed"
        className="size-1.5 shrink-0 rounded-full bg-destructive"
      />
    );
  }
  return null;
}

function RenameField({ title, finish }: { title: string; finish: (name: string | null) => void }) {
  const [name, setName] = useState(title);
  const finished = useRef(false);

  function end(next: string | null) {
    if (finished.current) return;
    finished.current = true;
    finish(next);
  }

  return (
    <Input
      aria-label="Research name"
      autoFocus
      maxLength={80}
      value={name}
      placeholder="Automatic name"
      onFocus={(event) => event.target.select()}
      onChange={(event) => setName(event.target.value)}
      onBlur={() => end(name === title ? null : name)}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === "Enter") end(name === title ? null : name);
        if (event.key === "Escape") end(null);
      }}
      className="h-6 min-w-0 flex-1 px-1.5 text-xs"
    />
  );
}

export function ResearchSidebar() {
  const {
    scope,
    researches,
    activeResearchId,
    operationalView,
    sidebarOpen,
    sidebarPinned,
    setSidebarOpen,
    toggleSidebarPin,
    selectResearch,
    newResearch,
    closeResearch,
    renameResearch,
    openOperational,
  } = useResearch();
  const [renaming, setRenaming] = useState<string | null>(null);
  const holdOpenRef = useRef(false);
  const status = useStatus();
  const activeCrawls = status.data?.peer?.activeCrawls ?? 0;
  const isSolo = Boolean(status.data?.peer?.solo);
  const closeTimerRef = useRef<number | null>(null);
  const openedByHoverRef = useRef(false);
  const wasOpenRef = useRef(sidebarOpen);

  function cancelClose() {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }

  function scheduleClose() {
    if (sidebarPinned || holdOpenRef.current || renaming !== null) return;
    cancelClose();
    closeTimerRef.current = window.setTimeout(() => {
      closeTimerRef.current = null;
      setSidebarOpen(false);
    }, HOVER_CLOSE_DELAY_MS);
  }

  useEffect(() => () => cancelClose(), []);

  useEffect(() => {
    const justOpened = sidebarOpen && !wasOpenRef.current;
    wasOpenRef.current = sidebarOpen;
    if (justOpened && !sidebarPinned && !openedByHoverRef.current) {
      const target = document.getElementById(researchElementId(activeResearchId));
      target?.focus();
    }
    if (!sidebarOpen) {
      openedByHoverRef.current = false;
    }
  }, [sidebarOpen, sidebarPinned, activeResearchId]);

  async function openMenu(id: string) {
    cancelClose();
    holdOpenRef.current = true;
    try {
      await showContextMenu([
        { label: "Rename", action: () => setRenaming(id) },
        { label: "Close", action: () => closeResearch(id) },
      ]);
    } finally {
      holdOpenRef.current = false;
    }
  }

  function finishRename(id: string, name: string | null) {
    if (name !== null) renameResearch(id, name);
    setRenaming(null);
    window.setTimeout(() => document.getElementById(researchElementId(id))?.focus());
  }

  function handleEdgeEnter() {
    cancelClose();
    if (!sidebarOpen) {
      openedByHoverRef.current = true;
      setSidebarOpen(true);
    }
  }

  function renderPanel(panelClassName: string): ReactNode {
    return (
      <aside
        id="research-sidebar"
        aria-label="Researches and navigation"
        className={panelClassName}
      >
        <div className="flex shrink-0 items-center justify-between border-b px-3 py-2">
          <OwcLogo className="h-3.5 w-auto text-foreground" />
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={sidebarPinned ? "Auto-hide sidebar" : "Pin sidebar"}
            aria-pressed={sidebarPinned}
            title={sidebarPinned ? "Auto-hide sidebar" : "Pin sidebar open"}
            onClick={toggleSidebarPin}
            className="text-muted-foreground hover:text-foreground"
          >
            {sidebarPinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
          </Button>
        </div>

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden px-2 py-2">
          <div className="mb-1 flex shrink-0 items-center justify-between px-1.5">
            <span className="type-label">Researches</span>
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label="New research"
              title={`New research (${shortcut("T")})`}
              onClick={() => newResearch()}
              className="size-5 text-muted-foreground hover:text-foreground"
            >
              <Plus className="size-3.5" />
            </Button>
          </div>

          <div role="list" aria-label="Open researches" className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
            {researches.map((item) => {
              const isActive = operationalView === null && item.id === activeResearchId;
              const title = researchTitle(item);
              const subtitle = researchSubtitle(item);
              return (
                <div
                  key={item.id}
                  role="listitem"
                  onContextMenu={(event) => {
                    if (renaming === item.id) return;
                    event.preventDefault();
                    void openMenu(item.id);
                  }}
                  className={cn(
                    "group flex items-start gap-1 rounded-[var(--control-radius)] px-1 py-1 transition-colors",
                    isActive
                      ? "bg-background text-foreground shadow-xs dark:bg-selected"
                      : "text-muted-foreground hover:bg-sidebar-row-hover hover:text-foreground",
                  )}
                >
                  {renaming === item.id ? (
                    <RenameField title={title} finish={(name) => finishRename(item.id, name)} />
                  ) : (
                    <button
                      type="button"
                      id={researchElementId(item.id)}
                      aria-current={isActive ? "page" : undefined}
                      onClick={() => selectResearch(item.id)}
                      onAuxClick={(event) => {
                        if (event.button === 1) {
                          event.preventDefault();
                          closeResearch(item.id);
                        }
                      }}
                      className="min-w-0 flex-1 cursor-default rounded-sm px-1 py-0.5 text-left outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    >
                      <div className="flex items-center gap-1.5">
                        <span
                          title={title}
                          className={cn("min-w-0 flex-1 truncate text-xs", isActive ? "font-semibold" : "font-medium")}
                        >
                          {title}
                        </span>
                        <ResearchStatusIndicator research={item} isActive={isActive} />
                      </div>
                      <p className="type-telemetry mt-0.5 truncate text-[10px] text-muted-foreground">
                        {subtitle}
                      </p>
                    </button>
                  )}
                  <button
                    type="button"
                    aria-label={`Close ${title}`}
                    title={`Close ${title}`}
                    onClick={(event) => {
                      event.stopPropagation();
                      closeResearch(item.id);
                    }}
                    className={cn(
                      "mt-0.5 flex size-4.5 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-opacity hover:bg-foreground/10 hover:text-foreground",
                      isActive
                        ? "opacity-70 hover:opacity-100"
                        : "opacity-0 group-hover:opacity-75 group-focus-within:opacity-75 hover:opacity-100",
                    )}
                  >
                    <X className="size-3" />
                  </button>
                </div>
              );
            })}
          </div>

          <div className="mt-2 shrink-0 border-t pt-2">
            <p className="type-label mb-1 px-1.5">{isSolo ? "Tools" : "Peer & network"}</p>
            <nav aria-label="Peer and network" className="space-y-0.5">
              {OPERATIONAL_ITEMS.map((item) => {
                const Icon = item.icon;
                const locked = isSolo && (item.view === "peer" || item.view === "network");
                const active = !locked && operationalView === item.view;
                return (
                  <button
                    key={item.view}
                    type="button"
                    aria-current={active ? "page" : undefined}
                    onClick={() => openOperational(item.view)}
                    className={cn(
                      "flex h-7 w-full cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2 text-left text-xs transition-colors",
                      locked
                        ? "text-muted-foreground/75 hover:bg-sidebar-row-hover hover:text-foreground"
                        : active
                          ? "bg-background font-semibold text-foreground shadow-xs dark:bg-selected"
                          : "text-muted-foreground hover:bg-sidebar-row-hover hover:text-foreground",
                    )}
                  >
                    <Icon className="size-3.5 shrink-0" aria-hidden="true" />
                    <span className="min-w-0 flex-1 truncate">{item.label}</span>
                    {locked && (
                      <Lock className="size-3 shrink-0 text-muted-foreground/75" aria-label="Requires a network" />
                    )}
                    {item.view === "crawls" && activeCrawls > 0 && (
                      <span className="rounded-full bg-info/15 px-1.5 py-0.5 text-[10.5px] font-medium text-info-foreground tabular-nums">
                        {activeCrawls}
                      </span>
                    )}
                    <span className="type-telemetry text-[10px] text-muted-foreground/70">
                      {shortcut(item.key)}
                    </span>
                  </button>
                );
              })}
            </nav>

            <div className="mt-1.5 border-t pt-1.5">
              <button
                type="button"
                onClick={() => {
                  if (!sidebarPinned) setSidebarOpen(false);
                  openNewCrawl(scope);
                }}
                className="flex h-7 w-full cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2 text-left text-xs text-muted-foreground transition-colors hover:bg-sidebar-row-hover hover:text-foreground"
              >
                <Plus className="size-3.5 shrink-0" aria-hidden="true" />
                <span className="min-w-0 flex-1 truncate">New crawl request…</span>
                <span className="type-telemetry text-[10px] text-muted-foreground/70">{shortcut("N")}</span>
              </button>
            </div>
          </div>
        </div>
      </aside>
    );
  }

  if (sidebarPinned) {
    return renderPanel("flex w-56 shrink-0 flex-col border-r bg-sidebar");
  }

  return (
    <>
      {!sidebarOpen && (
        <div
          aria-hidden="true"
          data-sidebar-edge="true"
          onMouseEnter={handleEdgeEnter}
          onMouseLeave={scheduleClose}
          className="absolute inset-y-0 left-0 z-30 w-1.5"
        />
      )}
      {sidebarOpen && (
        <>
          <div
            aria-hidden="true"
            data-sidebar-backdrop="true"
            onClick={() => setSidebarOpen(false)}
            className="absolute inset-0 z-30 bg-background/25"
          />
          <div
            data-sidebar-overlay="true"
            onMouseEnter={cancelClose}
            onMouseLeave={scheduleClose}
            className="animate-in slide-in-from-left-2 fade-in-0 duration-150 absolute inset-y-0 left-0 z-40 flex py-2 pl-2"
          >
            {renderPanel(
              "flex w-60 flex-col rounded-lg border bg-popover/95 shadow-lg backdrop-blur-xs",
            )}
          </div>
        </>
      )}
    </>
  );
}
