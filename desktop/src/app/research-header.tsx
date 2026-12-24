import { ArrowLeft, Compass, PanelLeft, SquareTerminal } from "lucide-react";
import { type KeyboardEvent, useRef } from "react";
import { cn } from "cn";
import { useResearch } from "@/app/research";
import {
  type ResearchView,
  researchTitle,
} from "@/app/research-state";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { hasPendingApproval, hasWatchedCrawl } from "@/features/agent/state";
import { useStatus } from "@/features/peer/queries";
import { shortcut } from "@/lib/native";
import { count } from "@/lib/text";

const RESEARCH_VIEWS: readonly { id: ResearchView; label: string; key: string }[] = [
  { id: "browse", label: "Browse", key: "1" },
  { id: "sql", label: "SQL", key: "2" },
  { id: "agent", label: "Agent", key: "3" },
];

export function ResearchHeader() {
  const {
    researches,
    active,
    operationalView,
    sidebarOpen,
    toggleSidebar,
    setResearchView,
    closeOperational,
  } = useResearch();
  const status = useStatus();
  const activeCrawls = status.data?.peer?.activeCrawls ?? 0;
  const viewRefs = useRef<Partial<Record<ResearchView, HTMLButtonElement | null>>>({});

  const title = researchTitle(active);
  const otherApproval = researches.some(
    (item) => item.id !== active.id && hasPendingApproval(item.agent),
  );
  const otherWakeup =
    !otherApproval &&
    researches.some((item) => item.id !== active.id && item.agent.unreadWakeup);
  const hasSidebarBadge = !sidebarOpen && (otherApproval || otherWakeup || activeCrawls > 0);
  const sidebarBadgeTone = otherApproval
    ? "bg-warning"
    : otherWakeup
      ? "bg-success"
      : "bg-info";
  const sidebarLabel =
    activeCrawls > 0
      ? `Toggle sidebar (${count(activeCrawls, "crawl")} running)`
      : "Toggle sidebar";

  const browseBusy = active.browse.loading;
  const sqlBusy = active.sql.run.status === "running";
  const sqlFailed = active.sql.run.status === "failed" && active.view !== "sql";
  const agentBusy =
    active.agent.sessionStatus === "starting" || active.agent.sessionStatus === "streaming";
  const agentApproval = hasPendingApproval(active.agent) && active.view !== "agent";
  const agentWakeup = !agentApproval && active.agent.unreadWakeup && active.view !== "agent";
  const agentWatching =
    !agentApproval && !agentWakeup && hasWatchedCrawl(active.agent) && active.view !== "agent";

  function handleViewKeyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") {
      nextIndex = (index + 1) % RESEARCH_VIEWS.length;
    } else if (event.key === "ArrowLeft") {
      nextIndex = (index - 1 + RESEARCH_VIEWS.length) % RESEARCH_VIEWS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = RESEARCH_VIEWS.length - 1;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    const next = RESEARCH_VIEWS[nextIndex].id;
    setResearchView(next);
    viewRefs.current[next]?.focus();
  }

  return (
    <header
      data-tauri-drag-region
      className="flex h-10 shrink-0 items-center justify-between gap-2 border-b bg-sidebar px-2.5 mac:pl-22"
    >
      <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-1.5">
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label={sidebarLabel}
          aria-expanded={sidebarOpen}
          aria-controls="research-sidebar"
          title={`Researches & navigation (${shortcut("\\")}) — or move pointer to left edge`}
          onClick={toggleSidebar}
          className="relative shrink-0 text-sidebar-foreground hover:bg-sidebar-row-hover"
        >
          <PanelLeft />
          {hasSidebarBadge && (
            <span
              aria-hidden="true"
              className={cn("absolute top-1 right-1 size-1.5 rounded-full", sidebarBadgeTone)}
            />
          )}
        </Button>

        {operationalView !== null ? (
          <Button
            type="button"
            variant="outline"
            size="xs"
            onClick={closeOperational}
            className="max-w-72 shrink-0"
          >
            <ArrowLeft />
            <span className="truncate">Back to {title}</span>
          </Button>
        ) : (
          <span
            title={title}
            className="min-w-0 truncate text-xs font-semibold text-foreground"
          >
            {title}
          </span>
        )}
      </div>

      {operationalView === null && (
        <div
          role="tablist"
          aria-label="Research view"
          className="inline-flex shrink-0 items-center rounded-[var(--control-radius)] border border-border bg-background p-0.5"
        >
          {RESEARCH_VIEWS.map((item, index) => {
            const selected = active.view === item.id;
            return (
              <button
                key={item.id}
                ref={(node) => {
                  viewRefs.current[item.id] = node;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`research-panel-${active.id}-${item.id}`}
                tabIndex={selected ? 0 : -1}
                title={`${item.label} (${shortcut(item.key)})`}
                onClick={() => setResearchView(item.id)}
                onKeyDown={(event) => handleViewKeyDown(event, index)}
                className={cn(
                  "inline-flex h-6 cursor-default items-center gap-1.5 rounded-[4px] px-2.5 text-xs transition-colors",
                  selected
                    ? "bg-secondary font-semibold text-foreground shadow-xs dark:bg-selected"
                    : "font-medium text-muted-foreground hover:text-foreground",
                )}
              >
                {item.id === "browse" ? (
                  browseBusy && !selected ? (
                    <LoadingTiles />
                  ) : (
                    <Compass className="size-3.5 shrink-0" aria-hidden="true" />
                  )
                ) : item.id === "sql" ? (
                  sqlBusy && !selected ? (
                    <LoadingTiles />
                  ) : (
                    <SquareTerminal className="size-3.5 shrink-0" aria-hidden="true" />
                  )
                ) : agentBusy && !selected ? (
                  <LoadingTiles />
                ) : (
                  <AgentIcon className="size-3.5 shrink-0" aria-hidden="true" />
                )}
                <span>{item.label}</span>
                {item.id === "sql" && sqlFailed && (
                  <span
                    role="img"
                    aria-label="Query failed"
                    title="Query failed"
                    className="size-1.5 shrink-0 rounded-full bg-destructive"
                  />
                )}
                {item.id === "agent" && agentApproval && (
                  <span
                    role="img"
                    aria-label="Approval needed"
                    title="Approval needed"
                    className="size-1.5 shrink-0 rounded-full bg-warning"
                  />
                )}
                {item.id === "agent" && agentWakeup && (
                  <span
                    role="img"
                    aria-label="Crawl continuation finished"
                    title="Crawl continuation finished"
                    className="size-1.5 shrink-0 rounded-full bg-success"
                  />
                )}
                {item.id === "agent" && agentWatching && (
                  <span
                    role="img"
                    aria-label="Watching crawl"
                    title="Watching crawl"
                    className="size-1.5 shrink-0 rounded-full bg-info"
                  />
                )}
              </button>
            );
          })}
        </div>
      )}
    </header>
  );
}
