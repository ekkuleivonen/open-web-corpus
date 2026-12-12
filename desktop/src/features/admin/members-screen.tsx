import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useMembership } from "@/app/membership";
import { FormError } from "@/components/ui/form-error";
import { useSelection } from "@/lib/use-selection";
import type { Member, Role } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { Tag } from "@/components/ui/tag";
import { count } from "@/lib/text";
import { AdminOnly } from "./admin-only";
import { type MemberAction, memberActions } from "./member-actions";
import { useMembers, useRemoveMember, useSetRole } from "./queries";

const roleOrder: Record<Role, number> = { owner: 0, admin: 1, member: 2, pending: 3, removed: 4 };

type Pending = { member: Member; action: MemberAction };

export function MembersScreen() {
  return (
    <AdminOnly title="Members">
      <Members />
    </AdminOnly>
  );
}

function Members() {
  const viewer = useMembership().data;
  const membersQuery = useMembers();
  const members = [...(membersQuery.data ?? [])].sort((a, b) => roleOrder[a.role] - roleOrder[b.role]);
  const setRole = useSetRole();
  const removeMember = useRemoveMember();
  const busy = setRole.isPending || removeMember.isPending;
  const [pending, setPending] = useState<Pending | null>(null);
  const { selected, selectedKey, select } = useSelection(members, (member) => member.memberId);
  const owners = members.filter((member) => member.role === "owner").length;
  const admins = members.filter((member) => member.role === "admin").length;

  function actionsFor(member: Member) {
    return viewer ? memberActions(viewer, member, owners) : [];
  }

  if (pending?.member.role === "owner" && owners < 2) setPending(null);

  function perform(member: Member, action: MemberAction, onSuccess?: () => void) {
    if (action.kind === "remove") removeMember.mutate(member.memberId, { onSuccess });
    else setRole.mutate({ memberId: member.memberId, role: action.role, current: member.role }, { onSuccess });
  }

  function request(member: Member, action: MemberAction) {
    if (!action.enabled || busy) return;
    setRole.reset();
    removeMember.reset();
    if (action.confirm) setPending({ member, action });
    else perform(member, action);
  }

  function openMenu(member: Member) {
    if (!viewer) return;
    const actions = actionsFor(member);
    void showContextMenu([
      ...actions.map((action) => ({ label: action.label, enabled: action.enabled && !busy, action: () => request(member, action) })),
      ...(actions.length > 0 ? (["separator"] as const) : []),
      { label: "Copy member id", action: () => copyText(member.memberId) },
    ]);
  }

  const columns: Column<Member>[] = [
    {
      key: "member",
      header: "Member",
      cell: (member) => (
        <span className="inline-flex items-center gap-2">
          <span className="font-mono">{member.memberId}</span>
          {member.memberId === viewer?.memberId && <Tag>you</Tag>}
        </span>
      ),
    },
    { key: "role", header: "Role", cell: (member) => member.role },
  ];

  return (
    <Screen
      title="Members"
      subtitle={`${count(owners, "owner")} and ${count(admins, "admin")}, from the network record. Members without a role are not listed yet.`}
      inspector={
        <Inspector>
          {selected && viewer ? (
            <MemberDetails
              member={selected}
              actions={actionsFor(selected)}
              busy={busy}
              error={pending ? null : (setRole.error ?? removeMember.error)}
              onAction={(action) => request(selected, action)}
            />
          ) : (
            <EmptyState className="h-full">No member selected</EmptyState>
          )}
        </Inspector>
      }
    >
      {membersQuery.isError ? (
        <EmptyState>Could not read the members: {membersQuery.error.message}</EmptyState>
      ) : membersQuery.isPending ? null : (
        <DataTable
          label="Members"
          rememberWidthsAs="members"
          rows={members}
          columns={columns}
          rowKey={(member) => member.memberId}
          selectedKey={selectedKey}
          onSelect={select}
          onContextMenu={openMenu}
        />
      )}
      <ConfirmAction
        pending={pending}
        busy={busy}
        error={pending ? (setRole.error ?? removeMember.error) : null}
        onCancel={() => setPending(null)}
        onConfirm={() => {
          if (pending) perform(pending.member, pending.action, () => setPending(null));
        }}
      />
    </Screen>
  );
}

type MemberDetailsProps = {
  member: Member;
  actions: MemberAction[];
  busy: boolean;
  error: Error | null;
  onAction: (action: MemberAction) => void;
};

function MemberDetails({ member, actions, busy, error, onAction }: MemberDetailsProps) {
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs break-all select-text">{member.memberId}</p>
      </InspectorSection>
      <InspectorSection title="Membership">
        <PropertyList rows={[["Role", member.role]]} />
      </InspectorSection>
      <InspectorSection title="Actions">
        {actions.length === 0 ? (
          <p className="text-xs text-muted-foreground">An owner cannot be removed or demoted. Only they can step down.</p>
        ) : (
          <div className="space-y-2">
            {actions.map((action) => (
              <div key={action.label} className="space-y-1">
                <Button
                  size="sm"
                  variant={action.kind === "remove" ? "destructive-outline" : "outline"}
                  className="w-full"
                  disabled={!action.enabled || busy}
                  onClick={() => onAction(action)}
                >
                  {action.label}
                </Button>
                {action.reason && <p className="text-[11px] text-muted-foreground">{action.reason}</p>}
              </div>
            ))}
            <FormError error={error} />
          </div>
        )}
      </InspectorSection>
    </>
  );
}

type ConfirmActionProps = {
  pending: Pending | null;
  busy: boolean;
  error: Error | null;
  onCancel: () => void;
  onConfirm: () => void;
};

function ConfirmAction({ pending, busy, error, onCancel, onConfirm }: ConfirmActionProps) {
  return (
    <Dialog open={pending !== null} onOpenChange={(open) => !open && onCancel()}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle className="pr-6">
            {pending?.member.role === "owner" ? "Step down as owner" : pending?.action.label}?
          </DialogTitle>
          {pending && pending.member.role !== "owner" && (
            <p className="font-mono text-xs break-all select-text">{pending.member.memberId}</p>
          )}
          <DialogDescription>{pending?.action.confirm}</DialogDescription>
        </DialogHeader>
        <FormError error={error} />
        <DialogFooter>
          <Button variant="ghost" size="sm" onClick={onCancel}>
            Cancel
          </Button>
          <Button
            variant={pending?.action.kind === "remove" ? "destructive" : "default"}
            size="sm"
            onClick={onConfirm}
            disabled={busy}
            autoFocus
          >
            {pending?.action.label}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
