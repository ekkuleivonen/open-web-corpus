import { Upload } from "lucide-react";
import { useEffect, useState } from "react";
import { CodeEditor } from "@/components/code-editor";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useMembership } from "@/features/network/queries";
import type { NetworkRecord } from "@/lib/control";
import { changedLines } from "@/lib/diff";
import { AdminOnly } from "./admin-only";
import { DiffView } from "./diff-view";
import { recordLanguage } from "./record-language";
import { useNetworkRecord, usePublishRecord } from "./queries";

export function NetworkRecordScreen() {
  return (
    <AdminOnly title="Network record">
      <NetworkRecordEditor />
    </AdminOnly>
  );
}

function NetworkRecordEditor() {
  const record = useNetworkRecord().data;
  const isOwner = useMembership().data?.role === "owner";
  const publish = usePublishRecord();
  const [draft, setDraft] = useState("");
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    if (record) setDraft(record.text);
  }, [record]);

  if (!record) return <Screen title="Network record">{null}</Screen>;

  const changes = changedLines(record.text, draft);
  const dirty = changes.length > 0;

  return (
    <Screen
      title="Network record"
      subtitle={`Version ${record.version}${dirty ? ", edited" : ""}`}
      actions={
        isOwner && (
          <>
            <Button variant="ghost" size="sm" disabled={!dirty} onClick={() => setDraft(record.text)}>
              Revert
            </Button>
            <Button size="sm" disabled={!dirty} onClick={() => setConfirming(true)}>
              <Upload />
              Publish…
            </Button>
          </>
        )
      }
      inspector={
        <Inspector>
          <RecordDetails record={record} isOwner={isOwner} />
          <InspectorSection title={dirty ? `Unpublished changes (${changes.length} lines)` : "Unpublished changes"}>
            {dirty ? <DiffView lines={changes} /> : <p className="text-xs text-muted-foreground">None.</p>}
          </InspectorSection>
          {publish.isError && (
            <InspectorSection>
              <p className="text-xs text-destructive-foreground">{String(publish.error.message)}</p>
            </InspectorSection>
          )}
        </Inspector>
      }
    >
      {record.text === "" ? (
        <EmptyState>This network has no record yet.</EmptyState>
      ) : (
        <CodeEditor label="Network record" value={draft} onChange={setDraft} readOnly={!isOwner} extensions={recordLanguage} className="flex-1" />
      )}
      <Dialog open={confirming} onOpenChange={setConfirming}>
        <DialogContent className="sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Publish version {record.version + 1}?</DialogTitle>
            <DialogDescription>
              It is signed with your member key and builds on version {record.version}. Every peer applies it when it
              arrives.
            </DialogDescription>
          </DialogHeader>
          <div className="max-h-80 overflow-auto">
            <DiffView lines={changes} />
          </div>
          <DialogFooter>
            <Button variant="ghost" size="sm" onClick={() => setConfirming(false)}>
              Cancel
            </Button>
            <Button
              size="sm"
              autoFocus
              disabled={publish.isPending}
              onClick={() =>
                publish.mutate({ baseVersion: record.version, text: draft }, { onSettled: () => setConfirming(false) })
              }
            >
              Publish
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </Screen>
  );
}

function RecordDetails({ record, isOwner }: { record: NetworkRecord; isOwner: boolean }) {
  return (
    <>
      <InspectorSection title="Current version">
        <PropertyList
          rows={[
            ["Version", String(record.version)],
            ["Published by", record.publishedBy],
            ["Published", record.publishedAt],
          ]}
        />
      </InspectorSection>
      <InspectorSection title="Who changes it">
        <p className="text-xs text-muted-foreground">
          {isOwner
            ? "Owners change the settings. Admins and owners are changed in Members."
            : "Only an owner can change the settings. You can read them here."}
        </p>
      </InspectorSection>
    </>
  );
}
