import { Link, useNavigate } from "@tanstack/react-router";
import { ArrowLeft, ArrowRight, RotateCw } from "lucide-react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { Button } from "@/components/ui/button";
import { useBrowse } from "@/features/browse/browse-context";
import { OmniboxInput } from "@/features/browse/omnibox";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { isMac, shortcut } from "@/lib/native";
import { destinations } from "./navigation";

export function BrowserBar() {
  const navigate = useNavigate();
  const {
    draft,
    setDraft,
    submit,
    goHome,
    goBack,
    goForward,
    reload,
    cancel,
    canBack,
    canForward,
    canReload,
    loading,
    isBrowseRoute,
    isHome,
    omniboxInputRef,
  } = useBrowse();

  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";

  return (
    <header
      data-tauri-drag-region
      className="flex h-13 shrink-0 items-center gap-2 border-b bg-sidebar px-4 mac:pl-23"
    >
      <div className="flex shrink-0 items-center gap-1">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          aria-label="Browse home"
          title="Browse home"
          onClick={() => {
            if (isBrowseRoute) {
              goHome();
            } else {
              void navigate({ to: "/browse" });
            }
          }}
          className="h-7 px-2 text-sidebar-foreground hover:bg-sidebar-row-hover [&_svg]:size-auto"
        >
          <OwcLogo className="h-3 w-auto" aria-hidden="true" />
        </Button>
        <div className="flex shrink-0 items-center gap-0.5">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Back"
            title={backTitle}
            disabled={!canBack}
            onClick={goBack}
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
            onClick={goForward}
            className="text-sidebar-foreground hover:bg-sidebar-row-hover"
          >
            <ArrowRight />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Reload"
            title="Reload"
            disabled={!canReload || loading}
            onClick={reload}
            className="text-sidebar-foreground hover:bg-sidebar-row-hover"
          >
            <RotateCw />
          </Button>
        </div>
      </div>

      {isHome ? (
        <div data-tauri-drag-region className="flex-1" />
      ) : (
        <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-2">
          <OmniboxInput
            value={draft}
            onChange={setDraft}
            onSubmit={submit}
            onCancel={cancel}
            loading={loading}
            inputRef={omniboxInputRef}
            className="w-full max-w-2xl"
          />
          <div data-tauri-drag-region className="hidden min-w-4 flex-1 sm:block" />
        </div>
      )}

      <div className="flex shrink-0 items-center gap-0.5">
        <nav aria-label="Primary" className="flex shrink-0 items-center gap-0.5">
          {destinations.map((item) => (
            <Link
              key={item.to}
              to={item.to}
              activeOptions={{ exact: true }}
              aria-label={item.label}
              title={`${item.label} (${shortcut(item.key)})`}
              draggable={false}
              className="flex h-7 cursor-default items-center gap-1.5 rounded-[var(--control-radius)] px-2 text-xs font-medium text-sidebar-muted-foreground transition-colors hover:bg-sidebar-row-hover hover:text-sidebar-foreground data-[status=active]:bg-selected data-[status=active]:font-semibold data-[status=active]:text-foreground [&_svg]:size-3.5 [&_svg]:shrink-0"
            >
              <item.icon aria-hidden="true" />
              <span className="hidden xl:inline">{item.label}</span>
            </Link>
          ))}
        </nav>
        <div aria-hidden="true" className="mx-1 h-4 w-px shrink-0 bg-border" />
        <NetworkSwitcher compact />
      </div>
    </header>
  );
}
