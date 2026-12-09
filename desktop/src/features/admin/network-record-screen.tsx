import { Upload } from "lucide-react";
import { useDeferredValue, useMemo, useState } from "react";
import { useMembership } from "@/app/membership";
import { CodeEditor } from "@/components/code-editor";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { FormError } from "@/components/ui/form-error";
import type { NetworkRecord } from "@/lib/control";
import { changedLines } from "@/lib/diff";
import { AdminOnly } from "./admin-only";
import { DiffView } from "./diff-view";
import { useNetworkRecord, usePublishRecord } from "./queries";
import { recordLanguage } from "./record-language";

type Edit = { text: string; baseVersion: number };

export function NetworkRecordScreen() {
  return (
    <AdminOnly title="Network record">
      <NetworkRecordLoader />
    </AdminOnly>
  );
}

function NetworkRecordLoader() {
  const record = useNetworkRecord();
  if (record.isError) {
    return (
      <Screen title="Network record">
        <EmptyState>Could not read the network record: {record.error.message}</EmptyState>
      </Screen>
    );
  }
  if (record.isPending) return <Screen title="Network record">{null}</Screen>;
  return <NetworkRecordEditor record={record.data} />;
}

function NetworkRecordEditor({ record }: { record: NetworkRecord }) {
  const isOwner = useMembership().data?.role === "owner";
  const publish = usePublishRecord();
  const [edit, setEdit] = useState<Edit | null>(null);
  const [confirming, setConfirming] = useState(false);
  const draft = edit?.text ?? record.text;
  const deferredDraft = useDeferredValue(draft);
  const changes = useMemo(() => changedLines(record.text, deferredDraft), [record.text, deferredDraft]);
  const dirty = draft !== record.text;
  const overtaken = edit !== null && edit.baseVersion !== record.version;

  function change(text: string) {
    setEdit((current) => ({ text, baseVersion: current?.baseVersion ?? record.version }));
  }

  function confirmPublish() {
    if (!edit) return;
    publish.mutate(
      { baseVersion: edit.baseVersion, text: edit.text },
      {
        onSuccess: () => {
          setEdit(null);
          setConfirming(false);
        },
      },
    );
  }

  return (
    <Screen
      title="Network record"
      subtitle={`Version ${record.version}${dirty ? ", edited" : ""}`}
      actions={
        isOwner && (
          <>
            {dirty && (
              <Button variant="ghost" size="sm" onClick={() => setEdit(null)}>
                Revert
              </Button>
            )}
            <Button
              size="sm"
              disabled={!dirty}
              onClick={() => {
                publish.reset();
                setConfirming(true);
              }}
            >
              <Upload />
              Publish…
            </Button>
          </>
        )
      }
      inspector={
        <Inspector>
          <RecordDetails record={record} isOwner={isOwner} />
          {overtaken && (
            <InspectorSection>
              <p className="text-xs text-warning-foreground">
                Version {record.version} was published while you edited version {edit.baseVersion}. Revert and make your
                change again on top of it.
              </p>
            </InspectorSection>
          )}
          <InspectorSection title={dirty ? `Unpublished changes (${changes.length} lines)` : "Unpublished changes"}>
            {dirty ? <DiffView lines={changes} /> : <p className="text-xs text-muted-foreground">None.</p>}
          </InspectorSection>
        </Inspector>
      }
    >
      <CodeEditor
        label="Network record"
        value={draft}
        onChange={change}
        readOnly={!isOwner}
        extensions={recordLanguage}
        placeholder={isOwner ? "This network has no record yet. Write its first version here." : undefined}
        className="flex-1"
      />
      <Dialog open={confirming} onOpenChange={setConfirming}>
        <DialogContent className="sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Publish version {record.version + 1}?</DialogTitle>
            <DialogDescription>
              It is signed with your member key and builds on version {edit?.baseVersion ?? record.version}. Every peer
              applies it when it arrives.
            </DialogDescription>
          </DialogHeader>
          <div className="max-h-80 overflow-auto">
            <DiffView lines={changes} />
          </div>
          <FormError error={publish.error} />
          <DialogFooter>
            <Button variant="ghost" size="sm" onClick={() => setConfirming(false)}>
              Cancel
            </Button>
            <Button size="sm" autoFocus disabled={publish.isPending} onClick={confirmPublish}>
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
