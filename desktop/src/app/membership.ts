import { useQuery } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const membershipKey = ["membership"] as const;

export function useMembership() {
  return useQuery({ queryKey: membershipKey, queryFn: control.membership });
}

export function useIsAdmin() {
  const role = useMembership().data?.role;
  return role === "admin" || role === "owner";
}
