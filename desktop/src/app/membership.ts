import { useStatus } from "@/features/peers/queries";
import type { Membership } from "@/lib/control";

export function useMembership() {
  const status = useStatus();
  const peer = status.data?.peer;
  const data: Membership | undefined = peer?.memberId && peer.role ? { memberId: peer.memberId, role: peer.role } : undefined;
  return { data, isPending: status.isPending, error: status.error };
}

export function useIsAdmin() {
  const role = useMembership().data?.role;
  return role === "admin" || role === "owner";
}
