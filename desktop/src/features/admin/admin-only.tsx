import type { ReactNode } from "react";
import { EmptyState, Screen } from "@/components/layout/screen";
import { useIsAdmin } from "@/features/network/queries";

export function AdminOnly({ title, children }: { title: string; children: ReactNode }) {
  const isAdmin = useIsAdmin();
  if (isAdmin) return children;
  return (
    <Screen title={title}>
      <EmptyState>Only a network's admins and owners can see this.</EmptyState>
    </Screen>
  );
}
