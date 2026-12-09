import { Link } from "@tanstack/react-router";
import { EyeOff, FileCog, type LucideIcon, Network, SquareTerminal, UserPlus, Users, Workflow } from "lucide-react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { useAccessRequests } from "@/features/admin/queries";
import { useCrawls } from "@/features/crawls/queries";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { useIsAdmin } from "@/features/network/queries";

const SIDEBAR_WIDTH = { initial: 224, min: 180, max: 360 };

type NavItem = {
  to: "/" | "/crawls" | "/peers" | "/admin/requests" | "/admin/removals" | "/admin/members" | "/admin/record";
  label: string;
  icon: LucideIcon;
  shortcut: string;
  count?: number;
};

export function Sidebar() {
  const isAdmin = useIsAdmin();
  const { size: width, resize, reset } = useResizableSize("sidebar", SIDEBAR_WIDTH);
  const crawling = useCrawls().data?.filter((crawl) => crawl.state === "crawling").length;
  const waiting = useAccessRequests().data?.length;

  const memberItems: NavItem[] = [
    { to: "/", label: "Query", icon: SquareTerminal, shortcut: "⌘1" },
    { to: "/crawls", label: "Crawls", icon: Workflow, shortcut: "⌘2", count: crawling },
    { to: "/peers", label: "Peers", icon: Network, shortcut: "⌘3" },
  ];

  const adminItems: NavItem[] = [
    { to: "/admin/requests", label: "Access requests", icon: UserPlus, shortcut: "⌘4", count: waiting },
    { to: "/admin/removals", label: "Content removals", icon: EyeOff, shortcut: "⌘5" },
    { to: "/admin/members", label: "Members", icon: Users, shortcut: "⌘6" },
    { to: "/admin/record", label: "Network record", icon: FileCog, shortcut: "⌘7" },
  ];

  return (
    <nav style={{ width }} className="relative flex shrink-0 flex-col border-r bg-sidebar">
      <ResizeHandle edge="right" size={width} onResize={resize} onReset={reset} label="Resize sidebar" />
      <div data-tauri-drag-region className="flex h-13 shrink-0 items-center px-4 mac:pl-23">
        <OwcLogo data-tauri-drag-region className="h-3 w-auto text-sidebar-foreground" />
      </div>
      <div className="px-2">
        <NetworkSwitcher />
      </div>
      <NavGroup items={memberItems} />
      {isAdmin && <NavGroup title="Admin" items={adminItems} />}
      <div data-tauri-drag-region className="flex-1" />
    </nav>
  );
}

function NavGroup({ title, items }: { title?: string; items: NavItem[] }) {
  return (
    <div className="mt-3 px-2">
      {title && <h2 className="px-2.5 pb-1 text-[11px] font-medium text-sidebar-muted-foreground/70">{title}</h2>}
      <ul className="space-y-px">
        {items.map((item) => (
          <li key={item.to}>
            <Link
              to={item.to}
              activeOptions={{ exact: true }}
              title={`${item.label} (${item.shortcut})`}
              draggable={false}
              className="flex h-7 cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-[13px] font-medium text-sidebar-muted-foreground hover:bg-sidebar-row-hover hover:text-sidebar-foreground data-[status=active]:bg-sidebar-row-active data-[status=active]:text-sidebar-foreground [&_svg]:size-4 [&_svg]:shrink-0"
            >
              <item.icon />
              {item.label}
              {item.count ? <span className="ml-auto text-[11px] font-normal tabular-nums opacity-70">{item.count}</span> : null}
            </Link>
          </li>
        ))}
      </ul>
    </div>
  );
}
