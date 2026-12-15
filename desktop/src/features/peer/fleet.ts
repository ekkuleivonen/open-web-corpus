import { useEffect, useReducer } from "react";
import type { QueryClient, UseQueryResult } from "@tanstack/react-query";
import {
  control,
  type Member,
  type Operation,
  type PeerDetails,
  type PeerStatus,
  type Target,
} from "@/lib/control";

export function members(peer: PeerStatus) {
  const removed = new Set(peer.removed);
  if (removed.has(peer.peerId) || peer.fleetIds[peer.peerId] !== peer.fleetId) return [];
  const ids = Object.keys(peer.fleetIds).filter((id) => peer.fleetIds[id] === peer.fleetId && !removed.has(id));
  return ids.sort((a, b) => Number(b === peer.peerId) - Number(a === peer.peerId));
}

export class Unreachable extends Error {}
class Rejected extends Error {}
class UnsupportedProtocol extends Error {}

export async function request(member: Member, operation: Operation) {
  const reply = await control.fleetPeer(member, operation);
  if (reply === "Rejected")
    throw new Rejected("Could not verify both peers in this fleet. Check membership.");
  if (reply === "UnsupportedProtocol")
    throw new UnsupportedProtocol("This peer doesn’t support this version of My fleet. Check for an OWC update.");
  if (reply === "Unreachable") throw new Unreachable("The peer didn’t answer.");
  if ("Failed" in reply) throw new Error(reply.Failed);
  if (reply.Details.peerId !== member.peerId) throw new Rejected("The peer ID changed.");
  return reply.Details;
}

export function fleetKey({ generation, networkId, fleetId, peerId }: Member) {
  return ["fleet", generation, networkId, fleetId, peerId] as const;
}

export function inspection(member: Member) {
  return {
    queryKey: fleetKey(member),
    queryFn: () => request(member, "Inspect"),
    retry: (failures: number, error: Error) => failures < 2 && error instanceof Unreachable,
    retryDelay: 500,
    refetchInterval: 15_000,
    gcTime: 30 * 60_000,
    networkMode: "always" as const,
  };
}

export type AfterSSH = { stopped: boolean; at: number };

export function inspectionState(query: UseQueryResult<PeerDetails>, afterSSH: AfterSSH | null) {
  if (query.error instanceof Rejected) return "rejected";
  if (query.error instanceof UnsupportedProtocol) return "unsupported";
  if (query.isError && !(query.error instanceof Unreachable)) return "failed";
  if (afterSSH && afterSSH.at >= query.dataUpdatedAt) {
    if (afterSSH.stopped) return "stopped";
    if (query.errorUpdatedAt <= afterSSH.at) return "reconnecting";
  }
  if (query.error instanceof Unreachable) return "recovery";
  if (query.failureCount || (query.isFetching && !query.isFetchedAfterMount)) return "checking";
  return query.isSuccess ? "running" : "checking";
}

export function known(client: QueryClient, member: Member) {
  return client.getQueryState<PeerDetails>(fleetKey(member));
}

export function useKnownPeers(client: QueryClient) {
  const [, refresh] = useReducer((n: number) => n + 1, 0);
  useEffect(
    () => client.getQueryCache().subscribe((event) => {
      if (event.query.queryKey[0] !== "fleet") return;
      if (event.type === "removed" || (event.type === "updated" && event.action.type === "success")) refresh();
    }),
    [client],
  );
  return (member: Member) => known(client, member);
}

function sshKey(member: Member) {
  return `ssh/${member.networkId}/${member.fleetId}/${member.peerId}`;
}

export function rememberSSH(member: Member, target: Target) {
  try {
    localStorage.setItem(sshKey(member), JSON.stringify(target));
    return true;
  } catch {
    return false;
  }
}

export function savedSSH(member: Member): Target | undefined {
  try {
    const target = JSON.parse(localStorage.getItem(sshKey(member)) ?? "null");
    if (typeof target?.ssh === "string" && (target.data === null || typeof target.data === "string"))
      return target;
  } catch {
    return undefined;
  }
}
