import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const networkKeys = {
  networks: ["networks"] as const,
  membership: ["membership"] as const,
};

export function useNetworks() {
  return useQuery({ queryKey: networkKeys.networks, queryFn: control.networks });
}

export function useMembership() {
  return useQuery({ queryKey: networkKeys.membership, queryFn: control.membership });
}

export function useIsAdmin() {
  const role = useMembership().data?.role;
  return role === "admin" || role === "owner";
}

export function useSelectNetwork() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.selectNetwork,
    onSuccess: () => queryClient.invalidateQueries(),
  });
}
