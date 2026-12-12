import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useStatus } from "@/features/peers/queries";
import { control, type DiaryEntry } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { useSelection } from "@/lib/use-selection";

const columns: Column<DiaryEntry>[] = [
  { key: "time", header: "Time (UTC)", className: "font-mono tabular-nums", cell: ({ fields }) => fields.time.slice(11, 23) },
  { key: "what", header: "What happened", cell: ({ fields }) => fields.what.replaceAll("_", " ") },
  {
    key: "took",
    header: "Took",
    align: "right",
    className: "tabular-nums",
    cell: ({ fields }) => fields.took_ms == null ? "—" : `${fields.took_ms} ms`,
  },
  {
    key: "details",
    header: "Details",
    className: "max-w-[30ch] text-muted-foreground",
    cell: ({ fields }) => String(fields.error ?? fields.problem ?? fields.address ?? fields.site ?? fields.peer ?? fields.reach ?? ""),
  },
];

export function DiaryScreen() {
  const status = useStatus();
  const network = status.data?.network;
  if (!network) return <Screen title="Diary"><EmptyState>{status.error?.message ?? "Finding the network…"}</EmptyState></Screen>;
  return <Diary key={network} network={network} />;
}

function Diary({ network }: { network: string }) {
  const [filter, setFilter] = useState("");
  const [paused, setPaused] = useState(false);
  const diary = useQuery({
    queryKey: ["diary", network],
    queryFn: () => control.diary(network),
    refetchInterval: paused ? false : 3000,
    refetchOnWindowFocus: !paused,
    gcTime: 0,
  });
  const search = filter.trim().toLowerCase();
  const entries = diary.data ?? [];
  const rows = search ? entries.filter(({ fields }) => JSON.stringify(fields).toLowerCase().replaceAll("_", " ").includes(search.replaceAll("_", " "))) : entries;
  const { selected, selectedKey, select } = useSelection(rows, (entry) => entry.id);

  return (
    <Screen
      title="Diary"
      subtitle={`This computer · ${network} · ${paused ? "Paused" : "Newest first"}`}
      actions={
        <>
          <Input type="search" className="h-7 w-40 text-xs" aria-label="Filter recent entries" placeholder="Filter recent entries" value={filter} onChange={(event) => setFilter(event.target.value)} />
          <Button size="sm" variant="outline" onClick={() => {
            if (paused) void diary.refetch();
            setPaused(!paused);
          }}>{paused ? "Resume" : "Pause"}</Button>
        </>
      }
      inspector={
        <Inspector>
          {selected ? (
            <InspectorSection title="Entry">
              <PropertyList rows={Object.entries(selected.fields).map(([key, value]) => [key, String(value)])} />
            </InspectorSection>
          ) : <EmptyState>No entry selected</EmptyState>}
        </Inspector>
      }
    >
      {diary.isError ? (
        <EmptyState>Could not read the diary: {String(diary.error)}</EmptyState>
      ) : diary.isPending ? null : rows.length === 0 ? (
        <EmptyState>{entries.length ? "No recent entries match this filter." : "This peer has not written anything yet."}</EmptyState>
      ) : (
        <DataTable
          label="Recent diary entries"
          rememberWidthsAs="diary"
          columns={columns}
          rows={rows}
          rowKey={(entry) => entry.id}
          selectedKey={selectedKey}
          onSelect={select}
          onContextMenu={({ fields }) => void showContextMenu([{ label: "Copy entry", action: () => copyText(JSON.stringify(fields)) }])}
        />
      )}
    </Screen>
  );
}
