import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { networkKeys } from "@/features/network/queries";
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

export function useStartPeer() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.start,
    onSettled: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: peerKeys.status }),
      queryClient.invalidateQueries({ queryKey: networkKeys.networks }),
    ]),
  });
}
