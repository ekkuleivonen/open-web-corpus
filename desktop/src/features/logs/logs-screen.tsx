import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useStatus } from "@/features/peer/queries";
import type { LogEntry } from "@/lib/control";
import { logsQuery } from "./queries";
import { copyText, showContextMenu } from "@/lib/native";
import { useSelection } from "@/lib/use-selection";

const columns: Column<LogEntry>[] = [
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

export function LogsScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { generation, network, ssh } = status.data;
  return <Logs key={generation} generation={generation} network={network} computer={ssh ?? "This computer"} />;
}

function Logs({ generation, network, computer }: { generation: number; network: string; computer: string }) {
  const [filter, setFilter] = useState("");
  const [paused, setPaused] = useState(false);
  const logs = useQuery(logsQuery(generation, paused));
  const search = filter.trim().toLowerCase();
  const entries = logs.isError ? [] : logs.data ?? [];
  const rows = search ? entries.filter(({ fields }) => JSON.stringify(fields).toLowerCase().replaceAll("_", " ").includes(search.replaceAll("_", " "))) : entries;
  const { selected, selectedKey, select } = useSelection(rows, (entry) => entry.id);

  return (
    <Screen
      title="Logs"
      subtitle={`${computer} · ${network} · ${paused ? "Paused" : "Newest first"}`}
      actions={
        <>
          <Input type="search" className="h-7 w-40 text-xs" aria-label="Filter recent entries" placeholder="Filter recent entries" value={filter} onChange={(event) => setFilter(event.target.value)} />
          <Button size="sm" variant="outline" disabled={logs.isFetching} onClick={() => void logs.refetch()}>Refresh</Button>
          <Button size="sm" variant="outline" onClick={() => setPaused(!paused)}>{paused ? "Resume" : "Pause"}</Button>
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
      {logs.isError ? (
        <EmptyState>Could not read the logs: {String(logs.error)}</EmptyState>
      ) : logs.isPending ? null : rows.length === 0 ? (
        <EmptyState>{entries.length ? "No recent entries match this filter." : "This peer has not written anything yet."}</EmptyState>
      ) : (
        <DataTable
          label="Recent log entries"
          rememberWidthsAs="logs"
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
