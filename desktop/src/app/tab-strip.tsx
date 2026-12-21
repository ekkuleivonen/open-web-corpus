import {
  Compass,
  Globe,
  Loader2,
  ScrollText,
  Search,
  Server,
  Sparkles,
  SquareTerminal,
  Waypoints,
  Workflow,
  X,
} from "lucide-react";
import { Fragment, type KeyboardEvent, useEffect, useRef } from "react";
import { cn } from "cn";
import { useTabs } from "@/app/tabs";
import { type WorkspaceTab, tabElementId, tabTitle } from "@/app/tabs-state";
import { hasPendingApproval } from "@/features/agent/state";

function TabIcon({ tab }: { tab: WorkspaceTab }) {
  if (tab.kind === "sql") {
    if (tab.run.status === "running") {
      return <Loader2 className="size-3.5 shrink-0 animate-spin" aria-hidden="true" />;
    }
    return <SquareTerminal className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.kind === "agent") {
    if (tab.sessionStatus === "starting" || tab.sessionStatus === "streaming") {
      return <Loader2 className="size-3.5 shrink-0 animate-spin" aria-hidden="true" />;
    }
    return <Sparkles className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.kind === "utility") {
    if (tab.view === "crawls") return <Workflow className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "peer") return <Server className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "logs") return <ScrollText className="size-3.5 shrink-0" aria-hidden="true" />;
    return <Waypoints className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.loading) {
    return <Loader2 className="size-3.5 shrink-0 animate-spin" aria-hidden="true" />;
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
  const { tabs, activeId, selectTab, closeTab } = useTabs();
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

  if (tabs.length < 2) return null;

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
    <div
      ref={stripRef}
      role="tablist"
      aria-label="Workspace tabs"
      data-tauri-drag-region
      onKeyDown={handleListKeyDown}
      className="flex h-9 shrink-0 items-center gap-0.5 overflow-x-auto overflow-y-hidden border-b bg-sidebar px-2"
    >
      {tabs.map((tab, index) => {
        const active = tab.id === activeId;
        const prevActive = index > 0 && tabs[index - 1].id === activeId;
        const title = tabTitle(tab);
        const hasInactiveSqlError = tab.kind === "sql" && tab.run.status === "failed" && !active;
        const hasInactiveApproval = tab.kind === "agent" && hasPendingApproval(tab) && !active;

        return (
          <Fragment key={tab.id}>
            {index > 0 && (
              <span
                aria-hidden="true"
                className={cn("h-3.5 w-px shrink-0 bg-border/75", (active || prevActive) && "opacity-0")}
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
              tabIndex={active ? 0 : -1}
              aria-selected={active}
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
                "group flex h-7 min-w-28 flex-1 cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-xs transition-colors",
                active
                  ? "bg-background font-medium text-foreground shadow-xs ring-1 ring-border/80 dark:bg-selected dark:ring-border/90"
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
                  active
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
  );
}
