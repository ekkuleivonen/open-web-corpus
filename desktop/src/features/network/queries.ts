import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const networkKeys = {
  networks: ["networks"] as const,
};

export function useNetworks() {
  return useQuery({ queryKey: networkKeys.networks, queryFn: control.networks });
}

export function useSelectedNetwork() {
  return useNetworks().data?.find((network) => network.selected)?.name;
}

export function useSelectNetwork() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.selectNetwork,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: networkKeys.networks }),
  });
}
