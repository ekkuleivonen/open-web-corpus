import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useMembership } from "@/features/network/queries";
import type { Member, Membership, Role } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { AdminOnly } from "./admin-only";
import { type MemberAction, memberActions } from "./member-actions";
import { useMembers, useRemoveMember, useSetRole } from "./queries";

const roleOrder: Record<Role, number> = { owner: 0, admin: 1, member: 2 };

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
  const members = [...(useMembers().data ?? [])].sort((a, b) => roleOrder[a.role] - roleOrder[b.role]);
  const setRole = useSetRole();
  const removeMember = useRemoveMember();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const selected = members.find((member) => member.memberId === selectedId);
  const admins = members.filter((member) => member.role !== "member").length;

  function perform(member: Member, action: MemberAction) {
    if (action.kind === "remove") removeMember.mutate(member.memberId);
    else setRole.mutate({ memberId: member.memberId, role: action.role });
  }

  function request(member: Member, action: MemberAction) {
    if (action.confirm) setPending({ member, action });
    else perform(member, action);
  }

  function openMenu(member: Member) {
    if (!viewer) return;
    const actions = memberActions(viewer, member);
    void showContextMenu([
      ...actions.map((action) => ({ label: action.label, enabled: action.enabled, action: () => request(member, action) })),
      ...(actions.length > 0 ? (["separator"] as const) : []),
      { label: "Copy Member ID", action: () => copyText(member.memberId) },
    ]);
  }

  const columns: Column<Member>[] = [
    {
      key: "member",
      header: "Member",
      cell: (member) => (
        <span className="inline-flex items-center gap-2">
          <span className="font-mono">{member.memberId}</span>
          {member.memberId === viewer?.memberId && <span className="text-muted-foreground">you</span>}
        </span>
      ),
    },
    { key: "role", header: "Role", cell: (member) => member.role },
    { key: "approved", header: "Approved", cell: (member) => <span className="text-muted-foreground">{member.approvedAt}</span> },
  ];

  return (
    <Screen
      title="Members"
      subtitle={`${members.length} members, ${admins} of them admins or owners`}
      inspector={
        <Inspector>
          {selected && viewer ? (
            <MemberDetails member={selected} viewer={viewer} onAction={(action) => request(selected, action)} />
          ) : (
            <EmptyState className="h-full">No member selected</EmptyState>
          )}
        </Inspector>
      }
    >
      <DataTable
        label="Members"
        rows={members}
        columns={columns}
        rowKey={(member) => member.memberId}
        selectedKey={selectedId}
        onSelect={(member) => setSelectedId(member.memberId)}
        onContextMenu={openMenu}
      />
      <ConfirmAction
        pending={pending}
        onCancel={() => setPending(null)}
        onConfirm={() => {
          if (pending) perform(pending.member, pending.action);
          setPending(null);
        }}
      />
    </Screen>
  );
}

function MemberDetails({ member, viewer, onAction }: { member: Member; viewer: Membership; onAction: (action: MemberAction) => void }) {
  const actions = memberActions(viewer, member);

  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs break-all select-text">{member.memberId}</p>
      </InspectorSection>
      <InspectorSection title="Membership">
        <PropertyList
          rows={[
            ["Role", member.role],
            ["Approved", member.approvedAt],
          ]}
        />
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
                  variant={action.kind === "remove" ? "destructive" : "outline"}
                  className="w-full"
                  disabled={!action.enabled}
                  onClick={() => onAction(action)}
                >
                  {action.label}
                </Button>
                {action.reason && <p className="text-[11px] text-muted-foreground">{action.reason}</p>}
              </div>
            ))}
          </div>
        )}
      </InspectorSection>
    </>
  );
}

function ConfirmAction({ pending, onCancel, onConfirm }: { pending: Pending | null; onCancel: () => void; onConfirm: () => void }) {
  return (
    <Dialog open={pending !== null} onOpenChange={(open) => !open && onCancel()}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>
            {pending?.action.label} {pending && <span className="font-mono font-normal">{pending.member.memberId}</span>}?
          </DialogTitle>
          <DialogDescription>{pending?.action.confirm}</DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="ghost" size="sm" onClick={onCancel}>
            Cancel
          </Button>
          <Button variant={pending?.action.kind === "remove" ? "destructive" : "default"} size="sm" onClick={onConfirm} autoFocus>
            {pending?.action.label}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
