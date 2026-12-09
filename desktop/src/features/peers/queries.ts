import { useQuery } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const peerKeys = {
  status: ["status"] as const,
  ownPeers: ["own-peers"] as const,
};

const STATUS_REFRESH_MS = 5000;

export function useStatus() {
  return useQuery({
    queryKey: peerKeys.status,
    queryFn: control.status,
    refetchInterval: STATUS_REFRESH_MS,
  });
}

export function useOwnPeers() {
  return useQuery({ queryKey: peerKeys.ownPeers, queryFn: control.ownPeers });
}
