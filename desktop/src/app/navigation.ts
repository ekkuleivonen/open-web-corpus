import {
  Compass,
  Layers,
  ScrollText,
  Server,
  SquareTerminal,
  Waypoints,
  Workflow,
} from "lucide-react";
import type { ComponentProps, ComponentType } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";

type Destination = {
  command: string;
  to: "/browse" | "/sql" | "/agent" | "/crawls" | "/peer" | "/logs" | "/network" | "/views";
  label: string;
  icon: ComponentType<ComponentProps<"svg">>;
  key: string;
};

export const destinations = [
  { command: "go-browse", to: "/browse", label: "Browse", icon: Compass, key: "1" },
  { command: "go-sql", to: "/sql", label: "SQL", icon: SquareTerminal, key: "2" },
  { command: "go-agent", to: "/agent", label: "Agent", icon: AgentIcon, key: "3" },
  { command: "go-crawls", to: "/crawls", label: "Crawls", icon: Workflow, key: "4" },
  { command: "go-peer", to: "/peer", label: "My fleet", icon: Server, key: "5" },
  { command: "go-logs", to: "/logs", label: "Logs", icon: ScrollText, key: "6" },
  { command: "go-network", to: "/network", label: "Network", icon: Waypoints, key: "7" },
  { command: "go-views", to: "/views", label: "Views", icon: Layers, key: "8" },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "refresh" | "new-crawl";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
