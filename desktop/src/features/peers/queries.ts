import { useQuery } from "@tanstack/react-query";
import { useChoices } from "@/features/network/queries";
import { control } from "@/lib/control";

export const peerKeys = {
  status: ["status"] as const,
  ownPeers: ["own-peers"] as const,
};

const STATUS_REFRESH_MS = 5000;

export function useStatus() {
  const choices = useChoices().data;
  return useQuery({
    queryKey: [...peerKeys.status, choices?.generation],
    enabled: !!choices?.selected,
    gcTime: 0,
    queryFn: control.status,
    refetchInterval: STATUS_REFRESH_MS,
    refetchIntervalInBackground: true,
    networkMode: "always",
  });
}

export function useOwnPeers() {
  return useQuery({ queryKey: peerKeys.ownPeers, queryFn: control.ownPeers });
}
