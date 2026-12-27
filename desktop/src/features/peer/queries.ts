import { useQuery } from "@tanstack/react-query";
import { useChoices } from "@/features/network/queries";
import { peerReadiness } from "@/features/peer/peer-lock";
import { control } from "@/lib/control";

export const peerKeys = {
  status: ["status"] as const,
};

const STATUS_REFRESH_MS = 5000;
const STATUS_LOCKED_REFRESH_MS = 1000;

export function useStatus() {
  const choices = useChoices().data;
  return useQuery({
    queryKey: [...peerKeys.status, choices?.generation],
    enabled: !!choices?.selected,
    gcTime: 0,
    queryFn: control.status,
    refetchInterval: (query) =>
      peerReadiness(query.state.data?.peer) === "ready" ? STATUS_REFRESH_MS : STATUS_LOCKED_REFRESH_MS,
    refetchIntervalInBackground: true,
    networkMode: "always",
  });
}
