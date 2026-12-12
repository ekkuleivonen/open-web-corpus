import { type LucideIcon, Workflow, BookOpen, Server, SquareTerminal } from "lucide-react";

type Destination = {
  command: string;
  to: "/" | "/crawls" | "/diary" | "/peer";
  label: string;
  icon: LucideIcon;
  key: string;
};

export const destinations = [
  { command: "go-query", to: "/", label: "Query", icon: SquareTerminal, key: "1" },
  { command: "go-crawls", to: "/crawls", label: "Crawls", icon: Workflow, key: "2" },
  { command: "go-peer", to: "/peer", label: "Peer", icon: Server, key: "3" },
  { command: "go-diary", to: "/diary", label: "Diary", icon: BookOpen, key: "4" },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "refresh" | "new-crawl";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
