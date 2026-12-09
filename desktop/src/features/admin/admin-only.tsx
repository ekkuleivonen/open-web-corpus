import type { ReactNode } from "react";
import { useMembership } from "@/app/membership";
import { EmptyState, Screen } from "@/components/layout/screen";

export function AdminOnly({ title, children }: { title: string; children: ReactNode }) {
  const membership = useMembership();
  const role = membership.data?.role;
  if (role === "admin" || role === "owner") return children;
  return (
    <Screen title={title}>
      {membership.isPending ? null : membership.isError ? (
        <EmptyState>Could not read your role: {membership.error.message}</EmptyState>
      ) : (
        <EmptyState>Only a network's admins and owners can see this.</EmptyState>
      )}
    </Screen>
  );
}
