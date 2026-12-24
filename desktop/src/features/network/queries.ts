import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control, type Choices } from "@/lib/control";

export const choicesKey = ["connections"] as const;

export function useChoices() {
  return useQuery({ queryKey: choicesKey, networkMode: "always", queryFn: control.savedConnections, staleTime: "static" });
}

export const replacingPeer = ["replace-peer"] as const;

export function useChangeConnection(mutationKey?: typeof replacingPeer) {
  const client = useQueryClient();
  return useMutation({
    mutationKey,
    meta: { inlineError: true },
    networkMode: "always",
    mutationFn: (change: () => Promise<Choices>) => change(),
    onSuccess: (choices) => client.setQueryData(choicesKey, choices),
  });
}
