import { type LucideIcon, Globe, Compass, Workflow, ScrollText, Server, SquareTerminal } from "lucide-react";

type Destination = {
  command: string;
  to: "/network" | "/explore" | "/query" | "/crawls" | "/logs" | "/peer";
  label: string;
  icon: LucideIcon;
  key: string;
};

export const destinations = [
  { command: "go-network", to: "/network", label: "Network", icon: Globe, key: "6" },
  { command: "go-explore", to: "/explore", label: "Explore", icon: Compass, key: "5" },
  { command: "go-query", to: "/query", label: "Query", icon: SquareTerminal, key: "1" },
  { command: "go-crawls", to: "/crawls", label: "Crawls", icon: Workflow, key: "2" },
  { command: "go-peer", to: "/peer", label: "My fleet", icon: Server, key: "3" },
  { command: "go-logs", to: "/logs", label: "Logs", icon: ScrollText, key: "4" },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "refresh" | "new-crawl";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
