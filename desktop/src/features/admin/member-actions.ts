import type { Member, Membership, Role } from "@/lib/control";

export type MemberAction =
  | { kind: "set-role"; label: string; role: Role; enabled: boolean; reason?: string; confirm?: string }
  | { kind: "remove"; label: string; enabled: boolean; reason?: string; confirm: string };

export function memberActions(viewer: Membership, member: Member, ownerCount: number): MemberAction[] {
  const isOwner = viewer.role === "owner";
  const isSelf = viewer.memberId === member.memberId;

  if (member.role === "owner") {
    return isSelf
      ? [
          {
            kind: "set-role",
            label: "Step down",
            role: "admin",
            enabled: ownerCount > 1,
            reason: ownerCount > 1 ? undefined : "You’re the only owner. Make another admin an owner before stepping down.",
            confirm: "You will stay an admin. Only another owner can make you an owner again.",
          },
        ]
      : [];
  }

  const actions: MemberAction[] = [];
  if (member.role === "member") {
    actions.push({ kind: "set-role", label: "Make admin", role: "admin", enabled: true });
  }
  if (member.role === "admin") {
    actions.push({
      kind: "set-role",
      label: "Make owner",
      role: "owner",
      enabled: isOwner,
      reason: isOwner ? undefined : "Only an owner can make another owner.",
      confirm: "An owner cannot be removed, and can only step down.",
    });
    actions.push({
      kind: "set-role",
      label: "Remove admin role",
      role: "member",
      enabled: isOwner,
      reason: isOwner ? undefined : "Only an owner can take the admin role away.",
    });
  }
  actions.push({
    kind: "remove",
    label: "Remove from network",
    enabled: !isSelf,
    reason: isSelf ? "To go, leave the network with owc peer leave." : undefined,
    confirm: "This removes the member and all their peers from the network.",
  });
  return actions;
}
