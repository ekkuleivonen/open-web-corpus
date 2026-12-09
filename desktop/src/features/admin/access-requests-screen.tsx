import { Check } from "lucide-react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { FormError } from "@/components/ui/form-error";
import type { AccessRequest } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { count } from "@/lib/text";
import { useSelection } from "@/lib/use-selection";
import { AdminOnly } from "./admin-only";
import { useAccessRequests, useApprove } from "./queries";

const columns: Column<AccessRequest>[] = [
  { key: "member", header: "Member", cell: (request) => <span className="font-mono">{request.memberId}</span> },
  {
    key: "note",
    header: "Note",
    className: "max-w-[60ch]",
    cell: (request) =>
      request.note ? <span className="truncate">{request.note}</span> : <span className="text-muted-foreground">No note</span>,
  },
  { key: "asked", header: "Asked", cell: (request) => <span className="text-muted-foreground">{request.askedAt}</span> },
];

export function AccessRequestsScreen() {
  return (
    <AdminOnly title="Access requests">
      <AccessRequests />
    </AdminOnly>
  );
}

function AccessRequests() {
  const requestsQuery = useAccessRequests();
  const requests = requestsQuery.data ?? [];
  const approve = useApprove();
  const { selected, selectedKey, select } = useSelection(requests, (request) => request.memberId);

  function openMenu(request: AccessRequest) {
    void showContextMenu([
      { label: "Approve", action: () => approve.mutate(request.memberId) },
      "separator",
      { label: "Copy member id", action: () => copyText(request.memberId) },
    ]);
  }

  return (
    <Screen
      title="Access requests"
      subtitle={`${count(requests.length, "person", "people")} waiting to join`}
      inspector={
        <Inspector>
          {selected ? (
            <>
              <InspectorSection>
                <p className="font-mono text-xs break-all select-text">{selected.memberId}</p>
                <p className="text-xs text-muted-foreground">Asked {selected.askedAt}</p>
              </InspectorSection>
              <InspectorSection title="Their note">
                {selected.note ? (
                  <p className="text-xs leading-relaxed whitespace-pre-line select-text">{selected.note}</p>
                ) : (
                  <p className="text-xs text-muted-foreground">They left no note. Who they are has to be known from outside the program.</p>
                )}
              </InspectorSection>
              <InspectorSection>
                <Button size="sm" className="w-full" onClick={() => approve.mutate(selected.memberId)} disabled={approve.isPending}>
                  <Check />
                  Approve
                </Button>
                <FormError error={approve.error} />
              </InspectorSection>
            </>
          ) : (
            <EmptyState className="h-full">No request selected</EmptyState>
          )}
        </Inspector>
      }
    >
      {requestsQuery.isError ? (
        <EmptyState>Could not read the access requests: {requestsQuery.error.message}</EmptyState>
      ) : requestsQuery.isPending ? null : requests.length === 0 ? (
        <EmptyState>Nobody is waiting to join.</EmptyState>
      ) : (
        <DataTable
          label="Access requests"
          rememberWidthsAs="access-requests"
          rows={requests}
          columns={columns}
          rowKey={(request) => request.memberId}
          selectedKey={selectedKey}
          onSelect={select}
          onContextMenu={openMenu}
        />
      )}
    </Screen>
  );
}
