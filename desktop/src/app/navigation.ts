import { type LucideIcon, Compass, Workflow, ScrollText, Server, SquareTerminal, Waypoints } from "lucide-react";

type Destination = {
  command: string;
  to: "/browse" | "/sql" | "/crawls" | "/peer" | "/logs" | "/network";
  label: string;
  icon: LucideIcon;
  key: string;
};

export const destinations = [
  { command: "go-browse", to: "/browse", label: "Browse", icon: Compass, key: "1" },
  { command: "go-sql", to: "/sql", label: "SQL", icon: SquareTerminal, key: "2" },
  { command: "go-crawls", to: "/crawls", label: "Crawls", icon: Workflow, key: "3" },
  { command: "go-peer", to: "/peer", label: "My fleet", icon: Server, key: "4" },
  { command: "go-logs", to: "/logs", label: "Logs", icon: ScrollText, key: "5" },
  { command: "go-network", to: "/network", label: "Network", icon: Waypoints, key: "6" },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "refresh" | "new-crawl";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
