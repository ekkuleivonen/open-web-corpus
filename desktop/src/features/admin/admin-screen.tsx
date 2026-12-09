import { Check } from "lucide-react";
import { Notice, Page, Section } from "@/components/layout/page";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useIsAdmin } from "@/features/network/queries";
import { useAccessRequests, useApprove, useRemovals } from "./queries";

export function AdminScreen() {
  const isAdmin = useIsAdmin();

  return (
    <Page title="Admin" description="Approve members, and see what was removed" sampleData>
      <div className="mx-auto max-w-3xl space-y-8 p-5">
        {isAdmin ? (
          <>
            <AccessRequests />
            <Removals />
          </>
        ) : (
          <Notice>Only a network's admins and owners can see this.</Notice>
        )}
      </div>
    </Page>
  );
}

function AccessRequests() {
  const requests = useAccessRequests();
  const approve = useApprove();

  return (
    <Section title="Access requests">
      {requests.data?.length === 0 ? (
        <Notice>Nobody is waiting to join.</Notice>
      ) : (
        <div className="rounded-xl border bg-card shadow-xs/5">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Member</TableHead>
                <TableHead>Asked</TableHead>
                <TableHead />
              </TableRow>
            </TableHeader>
            <TableBody>
              {requests.data?.map((request) => (
                <TableRow key={request.memberId}>
                  <TableCell className="font-mono text-xs">{request.memberId}</TableCell>
                  <TableCell className="text-muted-foreground">{request.askedAt}</TableCell>
                  <TableCell className="text-right">
                    <Button
                      size="xs"
                      variant="outline"
                      onClick={() => approve.mutate(request.memberId)}
                      disabled={approve.isPending}
                    >
                      <Check />
                      Approve
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </Section>
  );
}

function Removals() {
  const removals = useRemovals().data ?? [];

  return (
    <Section title="Removals">
      <div className="rounded-xl border bg-card shadow-xs/5">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Target</TableHead>
              <TableHead>By</TableHead>
              <TableHead>When</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {removals.map((removal) => (
              <TableRow key={removal.id}>
                <TableCell className="max-w-80">
                  <div className="flex items-center gap-2">
                    <Badge variant="outline">{removal.targetKind}</Badge>
                    <span className="truncate font-mono text-xs">{removal.target}</span>
                  </div>
                  {removal.note && <div className="mt-1 truncate text-xs text-muted-foreground">{removal.note}</div>}
                </TableCell>
                <TableCell className="font-mono text-xs">{removal.removedBy}</TableCell>
                <TableCell className="text-muted-foreground">{removal.removedAt}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </Section>
  );
}
