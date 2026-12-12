import { BookOpen, EyeOff, FileCog, type LucideIcon, Network, SquareTerminal, UserPlus, Users, Workflow } from "lucide-react";

type Destination = {
  command: string;
  to: "/" | "/crawls" | "/peers" | "/diary" | "/admin/requests" | "/admin/removals" | "/admin/members" | "/admin/record";
  label: string;
  icon: LucideIcon;
  key: string;
  admin: boolean;
};

export const destinations = [
  { command: "go-query", to: "/", label: "Query", icon: SquareTerminal, key: "1", admin: false },
  { command: "go-crawls", to: "/crawls", label: "Crawls", icon: Workflow, key: "2", admin: false },
  { command: "go-peers", to: "/peers", label: "Peers", icon: Network, key: "3", admin: false },
  { command: "go-diary", to: "/diary", label: "Diary", icon: BookOpen, key: "8", admin: false },
  { command: "go-requests", to: "/admin/requests", label: "Access requests", icon: UserPlus, key: "4", admin: true },
  { command: "go-removals", to: "/admin/removals", label: "Content removals", icon: EyeOff, key: "5", admin: true },
  { command: "go-members", to: "/admin/members", label: "Members", icon: Users, key: "6", admin: true },
  { command: "go-record", to: "/admin/record", label: "Network record", icon: FileCog, key: "7", admin: true },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "new-crawl" | "refresh";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
