import { Link } from "@tanstack/react-router";
import { OwcLogo } from "@/components/brand/owc-logo";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { useAccessRequests } from "@/features/admin/queries";
import { useCrawls } from "@/features/crawls/queries";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { shortcut } from "@/lib/native";
import { useIsAdmin } from "./membership";
import { type DestinationCommand, destinations } from "./navigation";

const SIDEBAR_WIDTH = { initial: 224, min: 180, max: 360 };

export function Sidebar() {
  const isAdmin = useIsAdmin();
  const { size: width, resize, commit, reset } = useResizableSize("sidebar", SIDEBAR_WIDTH);
  const crawling = useCrawls().data?.filter((crawl) => crawl.state === "crawling").length;
  const waiting = useAccessRequests({ enabled: isAdmin }).data?.length;
  const counts: Partial<Record<DestinationCommand, number>> = { "go-crawls": crawling, "go-requests": waiting };

  return (
    <nav style={{ width }} className="relative flex shrink-0 flex-col border-r bg-sidebar">
      <ResizeHandle edge="right" size={width} onResize={resize} onCommit={commit} onReset={reset} label="Resize sidebar" />
      <div data-tauri-drag-region className="flex h-13 shrink-0 items-center px-4 mac:pl-23">
        <OwcLogo data-tauri-drag-region className="h-3 w-auto text-sidebar-foreground" />
      </div>
      <div className="px-2">
        <NetworkSwitcher />
      </div>
      <NavGroup items={destinations.filter((destination) => !destination.admin)} counts={counts} />
      {isAdmin && <NavGroup title="Admin" items={destinations.filter((destination) => destination.admin)} counts={counts} />}
      <div data-tauri-drag-region className="flex-1" />
    </nav>
  );
}

type NavGroupProps = {
  title?: string;
  items: (typeof destinations)[number][];
  counts: Partial<Record<DestinationCommand, number>>;
};

function NavGroup({ title, items, counts }: NavGroupProps) {
  return (
    <div className="mt-3 px-2">
      {title && <h2 className="px-2.5 pb-1 text-[11px] font-medium text-sidebar-muted-foreground">{title}</h2>}
      <ul className="space-y-px">
        {items.map((item) => {
          const count = counts[item.command];
          return (
            <li key={item.to}>
              <Link
                to={item.to}
                activeOptions={{ exact: true }}
                title={`${item.label} (${shortcut(item.key)})`}
                draggable={false}
                className="flex h-7 cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-[13px] font-medium text-sidebar-muted-foreground hover:bg-sidebar-row-hover hover:text-sidebar-foreground data-[status=active]:bg-sidebar-row-active data-[status=active]:text-sidebar-foreground [&_svg]:size-4 [&_svg]:shrink-0"
              >
                <item.icon />
                {item.label}
                {count ? <span className="ml-auto text-[11px] font-normal tabular-nums opacity-80">{count}</span> : null}
              </Link>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
