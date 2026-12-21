import {
  Compass,
  Globe,
  Loader2,
  ScrollText,
  Search,
  Server,
  SquareTerminal,
  Workflow,
  X,
} from "lucide-react";
import { cn } from "cn";
import { useTabs } from "@/app/tabs";
import { type WorkspaceTab, tabTitle } from "@/app/tabs-state";

function TabIcon({ tab }: { tab: WorkspaceTab }) {
  if (tab.kind === "sql") {
    return <SquareTerminal className="size-3.5 shrink-0" aria-hidden="true" />;
  }
  if (tab.kind === "utility") {
    if (tab.view === "crawls") return <Workflow className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "peer") return <Server className="size-3.5 shrink-0" aria-hidden="true" />;
    if (tab.view === "logs") return <ScrollText className="size-3.5 shrink-0" aria-hidden="true" />;
    return <Globe className="size-3.5 shrink-0" aria-hidden="true" />;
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

  if (tabs.length < 2) return null;

  return (
    <div
      role="tablist"
      aria-label="Workspace tabs"
      className="flex h-9 shrink-0 items-center gap-1 border-b bg-sidebar/70 px-2"
    >
      {tabs.map((tab) => {
        const active = tab.id === activeId;
        const title = tabTitle(tab);
        return (
          <div
            key={tab.id}
            role="tab"
            tabIndex={active ? 0 : -1}
            aria-selected={active}
            title={title}
            onClick={() => selectTab(tab.id)}
            onAuxClick={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                closeTab(tab.id);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                selectTab(tab.id);
              }
            }}
            className={cn(
              "group flex h-7 min-w-0 max-w-64 flex-1 cursor-default items-center gap-2 rounded-[var(--control-radius)] border px-2.5 text-xs transition-colors",
              active
                ? "border-border/70 bg-background font-medium text-foreground shadow-2xs"
                : "border-transparent text-muted-foreground hover:bg-sidebar-row-hover hover:text-foreground",
            )}
          >
            <TabIcon tab={tab} />
            <span className="min-w-0 flex-1 truncate">{title}</span>
            <button
              type="button"
              aria-label="Close tab"
              title="Close tab"
              onClick={(event) => {
                event.stopPropagation();
                closeTab(tab.id);
              }}
              className={cn(
                "flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-opacity hover:bg-foreground/10 hover:text-foreground",
                active
                  ? "opacity-75 hover:opacity-100"
                  : "opacity-0 group-hover:opacity-75 group-focus-within:opacity-75 hover:opacity-100",
              )}
            >
              <X className="size-3" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
