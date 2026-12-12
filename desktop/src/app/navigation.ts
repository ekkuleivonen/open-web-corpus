import { type LucideIcon, Server, SquareTerminal } from "lucide-react";

type Destination = {
  command: string;
  to: "/" | "/peer";
  label: string;
  icon: LucideIcon;
  key: string;
};

export const destinations = [
  { command: "go-query", to: "/", label: "Query", icon: SquareTerminal, key: "1" },
  { command: "go-peer", to: "/peer", label: "Peer", icon: Server, key: "2" },
] as const satisfies readonly Destination[];

export type DestinationCommand = (typeof destinations)[number]["command"];
export type AppCommand = DestinationCommand | "refresh";

export function destinationFor(command: string) {
  return destinations.find((destination) => destination.command === command);
}
