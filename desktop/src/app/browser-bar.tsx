import {
  ArrowLeft,
  ArrowRight,
  Check,
  Compass,
  Menu,
  Plus,
  ScrollText,
  Server,
  Sparkles,
  SquareTerminal,
  Waypoints,
  Workflow,
} from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { openNewCrawl } from "@/app/session";
import { TabStrip } from "@/app/tab-strip";
import { useTabs } from "@/app/tabs";
import {
  type UtilityView,
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  committedBrowseInput,
  isStartPageTab,
} from "@/app/tabs-state";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuShortcut,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { OmniboxInput } from "@/features/browse/omnibox";
import { useStatus } from "@/features/peer/queries";
import { isMac, shortcut } from "@/lib/native";
import { count } from "@/lib/text";

export function BrowserBar() {
  const {
    scope,
    tabs,
    active,
    quickDraft,
    setQuickDraft,
    openBrowseTab,
    openSqlTab,
    openAgentTab,
    openUtilityTab,
    setBrowseDraft,
    submitBrowse,
    goBrowseBack,
    goBrowseForward,
    reloadBrowse,
    cancelBrowse,
    omniboxInputRef,
  } = useTabs();
  const status = useStatus();
  const activeCrawls = status.data?.peer?.activeCrawls ?? 0;
  const [newTabMenuOpen, setNewTabMenuOpen] = useState(false);

  const blankStartPage = isStartPageTab(active);
  const activeBrowse = active.kind === "browse" ? active : null;
  const activeUtility: UtilityView | null = active.kind === "utility" ? active.view : null;
  const canBack = canBrowseBack(active);
  const canForward = canBrowseForward(active);
  const canReload = canBrowseReload(active);

  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";
  const menuLabel = activeCrawls > 0 ? `Menu (${count(activeCrawls, "crawl")} running)` : "Menu";

  const omniboxValue = activeBrowse ? activeBrowse.draft : quickDraft;
  const omniboxLoading = activeBrowse ? activeBrowse.loading : false;
  const committedInput = activeBrowse ? committedBrowseInput(activeBrowse) : null;

  function handleOmniboxChange(value: string) {
    if (activeBrowse) {
      setBrowseDraft(activeBrowse.id, value);
    } else {
      setQuickDraft(value);
    }
  }

  function handleOmniboxSubmit(value: string) {
    const trimmed = value.trim();
    if (!trimmed) return;
    if (activeBrowse) {
      submitBrowse(activeBrowse.id, trimmed);
    } else {
      setQuickDraft("");
      openBrowseTab(trimmed, { autoFetch: true });
    }
  }

  function handleOmniboxRevert() {
    if (activeBrowse && !activeBrowse.loading && committedInput !== null && activeBrowse.draft !== committedInput) {
      setBrowseDraft(activeBrowse.id, committedInput);
    }
  }

  return (
    <div className="shrink-0">
      <header
        data-tauri-drag-region
        className={cn(
          "grid h-13 shrink-0 grid-cols-[1fr_minmax(280px,580px)_1fr] items-center gap-3 bg-sidebar px-4",
          tabs.length < 2 && "border-b",
        )}
      >
        <div data-tauri-drag-region className="flex min-w-0 items-center gap-1 mac:pl-19">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Back"
            title={backTitle}
            disabled={!canBack}
            onClick={() => goBrowseBack()}
            className="text-sidebar-foreground hover:bg-sidebar-row-hover"
          >
            <ArrowLeft />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Forward"
            title={forwardTitle}
            disabled={!canForward}
            onClick={() => goBrowseForward()}
            className="text-sidebar-foreground hover:bg-sidebar-row-hover"
          >
            <ArrowRight />
          </Button>
        </div>

        <div data-tauri-drag-region className="flex min-w-0 justify-center">
          {!blankStartPage && (
            <OmniboxInput
              value={omniboxValue}
              onChange={handleOmniboxChange}
              onSubmit={handleOmniboxSubmit}
              onCancel={() => cancelBrowse()}
              onEscape={handleOmniboxRevert}
              onBlur={handleOmniboxRevert}
              onReload={canReload ? () => reloadBrowse() : undefined}
              canReload={canReload}
              loading={omniboxLoading}
              placeholder={
                activeBrowse ? "Enter a URL or search saved pages…" : "Open a URL or search in a new tab…"
              }
              inputRef={omniboxInputRef}
              className="w-full"
            />
          )}
        </div>

        <div data-tauri-drag-region className="flex min-w-0 items-center justify-end gap-1">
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
                <Sparkles />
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
      <TabStrip />
    </div>
  );
}
