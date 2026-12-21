import {
  ArrowLeft,
  ArrowRight,
  Compass,
  Globe,
  Plus,
  ScrollText,
  Server,
  SlidersHorizontal,
  SquareTerminal,
  Workflow,
} from "lucide-react";
import { useState } from "react";
import { openNewCrawl } from "@/app/session";
import { TabStrip } from "@/app/tab-strip";
import { useTabs } from "@/app/tabs";
import {
  canBrowseBack,
  canBrowseForward,
  canBrowseReload,
  isBlankBrowseTab,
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
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { useStatus } from "@/features/peer/queries";
import { isMac, shortcut } from "@/lib/native";

export function BrowserBar() {
  const {
    scope,
    active,
    quickDraft,
    setQuickDraft,
    openBrowseTab,
    openSqlTab,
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

  const blankBrowse = isBlankBrowseTab(active);
  const activeBrowse = active.kind === "browse" ? active : null;
  const canBack = canBrowseBack(active);
  const canForward = canBrowseForward(active);
  const canReload = canBrowseReload(active);

  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";

  const omniboxValue = activeBrowse ? activeBrowse.draft : quickDraft;
  const omniboxLoading = activeBrowse ? activeBrowse.loading : false;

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
      openBrowseTab(trimmed);
    }
  }

  return (
    <div className="shrink-0">
      <header
        data-tauri-drag-region
        className="grid h-13 shrink-0 grid-cols-[1fr_minmax(280px,580px)_1fr] items-center gap-3 border-b bg-sidebar px-4 mac:pl-23"
      >
        <div data-tauri-drag-region className="flex min-w-0 items-center gap-1">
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
          {!blankBrowse && (
            <OmniboxInput
              value={omniboxValue}
              onChange={handleOmniboxChange}
              onSubmit={handleOmniboxSubmit}
              onCancel={() => cancelBrowse()}
              onReload={canReload ? () => reloadBrowse() : undefined}
              canReload={canReload}
              loading={omniboxLoading}
              placeholder="Enter a URL or search saved pages…"
              inputRef={omniboxInputRef}
              className="w-full"
            />
          )}
        </div>

        <div data-tauri-drag-region className="flex min-w-0 items-center justify-end gap-1.5">
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label="Operations and network"
                title="Operations & peer"
                className="relative text-sidebar-foreground hover:bg-sidebar-row-hover"
              >
                <SlidersHorizontal />
                {activeCrawls > 0 && (
                  <span
                    aria-hidden="true"
                    className="absolute top-1 right-1 size-1.5 rounded-full bg-info"
                  />
                )}
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-48">
              <DropdownMenuItem onSelect={() => openUtilityTab("crawls")}>
                <Workflow />
                Crawls
                <DropdownMenuShortcut>{shortcut("3")}</DropdownMenuShortcut>
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => openUtilityTab("peer")}>
                <Server />
                My fleet
                <DropdownMenuShortcut>{shortcut("4")}</DropdownMenuShortcut>
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => openUtilityTab("logs")}>
                <ScrollText />
                Logs
                <DropdownMenuShortcut>{shortcut("5")}</DropdownMenuShortcut>
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => openUtilityTab("network")}>
                <Globe />
                Network
                <DropdownMenuShortcut>{shortcut("6")}</DropdownMenuShortcut>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={() => openNewCrawl(scope)}>
                <Plus />
                New Crawl Request…
                <DropdownMenuShortcut>{shortcut("N")}</DropdownMenuShortcut>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>

          <NetworkSwitcher compact />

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
            <DropdownMenuContent align="end" className="min-w-44">
              <DropdownMenuItem
                onSelect={() => {
                  setNewTabMenuOpen(false);
                  openBrowseTab();
                }}
              >
                <Compass />
                New Browse tab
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
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>
      <TabStrip />
    </div>
  );
}
