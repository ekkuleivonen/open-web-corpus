import { Link } from "@tanstack/react-router";
import { OwcLogo } from "@/components/brand/owc-logo";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { shortcut } from "@/lib/native";
import { destinations } from "./navigation";

const SIDEBAR_WIDTH = { initial: 180, min: 160, max: 360 };

export function Sidebar() {
  const { size: width, resize, commit, reset } = useResizableSize("sidebar", SIDEBAR_WIDTH);

  return (
    <nav style={{ width }} className="relative flex shrink-0 flex-col border-r bg-sidebar">
      <ResizeHandle edge="right" size={width} onResize={resize} onCommit={commit} onReset={reset} label="Resize sidebar" />
      <div data-tauri-drag-region className="flex h-13 shrink-0 items-center px-4 mac:pl-23">
        <OwcLogo data-tauri-drag-region className="h-3 w-auto text-sidebar-foreground" />
      </div>
      <div className="px-2">
        <NetworkSwitcher />
      </div>
      <NavGroup items={destinations} />
      <div data-tauri-drag-region className="flex-1" />
    </nav>
  );
}

function NavGroup({ items }: { items: readonly (typeof destinations)[number][] }) {
  return (
    <div className="mt-3 px-2">
      <ul className="space-y-px">
        {items.map((item) => {
          return (
            <li key={item.to}>
              <Link
                to={item.to}
                activeOptions={{ exact: true }}
                title={`${item.label} (${shortcut(item.key)})`}
                draggable={false}
                className="flex h-7 cursor-default items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-[13px] font-medium text-sidebar-muted-foreground hover:bg-sidebar-row-hover hover:text-sidebar-foreground data-[status=active]:bg-selected data-[status=active]:font-semibold data-[status=active]:text-sidebar-foreground [&_svg]:size-4 [&_svg]:shrink-0"
              >
                <item.icon />
                {item.label}
              </Link>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
