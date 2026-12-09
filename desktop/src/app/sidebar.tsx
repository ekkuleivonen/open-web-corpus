import { Link } from "@tanstack/react-router";
import { type LucideIcon, Network, ShieldCheck, SquareTerminal, Workflow } from "lucide-react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { NetworkSwitcher } from "@/features/network/network-switcher";
import { useIsAdmin } from "@/features/network/queries";
import { PeerIndicator } from "@/features/peers/peer-indicator";

type NavItem = { to: "/" | "/crawls" | "/peers" | "/admin"; label: string; icon: LucideIcon };

const memberItems: NavItem[] = [
  { to: "/", label: "Query", icon: SquareTerminal },
  { to: "/crawls", label: "Crawls", icon: Workflow },
  { to: "/peers", label: "Peers", icon: Network },
];

const adminItem: NavItem = { to: "/admin", label: "Admin", icon: ShieldCheck };

export function Sidebar() {
  const items = useIsAdmin() ? [...memberItems, adminItem] : memberItems;

  return (
    <nav className="flex w-56 shrink-0 flex-col border-r bg-sidebar p-2">
      <div className="flex h-10 items-center px-2.5">
        <OwcLogo className="h-4.5 w-auto text-sidebar-foreground" />
      </div>
      <NetworkSwitcher />
      <ul className="mt-3 space-y-0.5">
        {items.map((item) => (
          <li key={item.to}>
            <Link
              to={item.to}
              activeOptions={{ exact: true }}
              className="flex h-8 items-center gap-2 rounded-[var(--control-radius)] px-2.5 text-sm font-medium text-sidebar-muted-foreground/80 hover:bg-sidebar-row-hover hover:text-sidebar-foreground data-[status=active]:bg-sidebar-row-active data-[status=active]:text-sidebar-foreground [&_svg]:size-4 [&_svg]:shrink-0"
            >
              <item.icon />
              {item.label}
            </Link>
          </li>
        ))}
      </ul>
      <div className="mt-auto">
        <PeerIndicator />
      </div>
    </nav>
  );
}
