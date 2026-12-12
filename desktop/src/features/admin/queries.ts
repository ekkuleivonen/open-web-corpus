import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { peerKeys } from "@/features/peers/queries";
import { control } from "@/lib/control";

export const adminKeys = {
  accessRequests: ["access-requests"] as const,
  removals: ["removals"] as const,
  members: ["members"] as const,
  record: ["network-record"] as const,
};

export function useAccessRequests({ enabled = true }: { enabled?: boolean } = {}) {
  return useQuery({ queryKey: adminKeys.accessRequests, queryFn: control.accessRequests, enabled });
}

export function useApprove() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.approve,
    onSuccess: () =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: adminKeys.accessRequests }),
        queryClient.invalidateQueries({ queryKey: adminKeys.members }),
      ]),
  });
}

export function useRemovals() {
  return useQuery({ queryKey: adminKeys.removals, queryFn: control.removals });
}

export function useRemove() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.remove,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: adminKeys.removals }),
  });
}

export function useNetworkRecord() {
  return useQuery({ queryKey: adminKeys.record, queryFn: control.networkRecord });
}

export function usePublishRecord() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.publishRecord,
    onSuccess: (record) => {
      queryClient.setQueryData(adminKeys.record, record);
      return queryClient.invalidateQueries({ queryKey: adminKeys.members });
    },
  });
}

export function useMembers() {
  return useQuery({ queryKey: adminKeys.members, queryFn: control.members });
}

export function useSetRole() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.setRole,
    onSuccess: () =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: adminKeys.members }),
        queryClient.invalidateQueries({ queryKey: adminKeys.record }),
        queryClient.invalidateQueries({ queryKey: peerKeys.status }),
      ]),
  });
}

export function useRemoveMember() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.removeMember,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: adminKeys.members }),
  });
}
