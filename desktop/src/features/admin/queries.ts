import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const adminKeys = {
  accessRequests: ["access-requests"] as const,
  removals: ["removals"] as const,
};

export function useAccessRequests() {
  return useQuery({ queryKey: adminKeys.accessRequests, queryFn: control.accessRequests });
}

export function useApprove() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.approve,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: adminKeys.accessRequests }),
  });
}

export function useRemovals() {
  return useQuery({ queryKey: adminKeys.removals, queryFn: control.removals });
}
