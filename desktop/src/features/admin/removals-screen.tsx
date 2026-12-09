import { Plus } from "lucide-react";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Breakable } from "@/components/breakable";
import { Button } from "@/components/ui/button";
import type { Removal } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { AdminOnly } from "./admin-only";
import { NewRemovalDialog } from "./new-removal-dialog";
import { useRemovals } from "./queries";

const columns: Column<Removal>[] = [
  { key: "kind", header: "Kind", cell: (removal) => removal.targetKind },
  { key: "target", header: "Target", cell: (removal) => <span className="font-mono">{removal.target}</span> },
  { key: "by", header: "Removed by", cell: (removal) => <span className="font-mono">{removal.removedBy}</span> },
  {
    key: "when",
    header: "When",
    className: "font-mono tabular-nums text-muted-foreground",
    cell: (removal) => removal.removedAt,
  },
];

export function RemovalsScreen() {
  return (
    <AdminOnly title="Content removals">
      <Removals />
    </AdminOnly>
  );
}

function Removals() {
  const removals = useRemovals().data ?? [];
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const selected = removals.find((removal) => removal.id === selectedId) ?? removals[0];

  function openMenu(removal: Removal) {
    void showContextMenu([{ label: "Copy target", action: () => copyText(removal.target) }]);
  }

  return (
    <Screen
      title="Content removals"
      subtitle="Captures, pages and hosts taken out of the corpus. Every removal is public."
      actions={
        <Button variant="outline" size="sm" onClick={() => setCreating(true)}>
          <Plus />
          New removal
        </Button>
      }
      inspector={
        <Inspector>
          {selected ? (
            <>
              <InspectorSection>
                <p className="font-mono text-xs select-text">
                  <Breakable text={selected.target} />
                </p>
              </InspectorSection>
              <InspectorSection title="Public note">
                {selected.note ? (
                  <p className="text-xs leading-relaxed select-text">{selected.note}</p>
                ) : (
                  <p className="text-xs text-muted-foreground">No note was given.</p>
                )}
              </InspectorSection>
              <InspectorSection title="Removal">
                <PropertyList
                  rows={[
                    ["Kind", selected.targetKind],
                    ["Removed by", selected.removedBy],
                    ["When", selected.removedAt],
                  ]}
                />
              </InspectorSection>
            </>
          ) : (
            <EmptyState className="h-full">No removal selected</EmptyState>
          )}
        </Inspector>
      }
    >
      {removals.length === 0 ? (
        <EmptyState>Nothing has been removed.</EmptyState>
      ) : (
        <DataTable
          label="Content removals"
          rows={removals}
          columns={columns}
          rowKey={(removal) => removal.id}
          selectedKey={selected?.id}
          onSelect={(removal) => setSelectedId(removal.id)}
          onContextMenu={openMenu}
        />
      )}
      <NewRemovalDialog open={creating} onOpenChange={setCreating} />
    </Screen>
  );
}
