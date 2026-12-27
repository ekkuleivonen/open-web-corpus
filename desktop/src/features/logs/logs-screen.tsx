import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorButton, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button, RefreshButton } from "@/components/ui/button";
import { Timestamp } from "@/components/timestamp";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { useStatus } from "@/features/peer/queries";
import type { LogEntry, LogLevel } from "@/lib/control";
import { logsQuery } from "./queries";
import { copyText, showContextMenu } from "@/lib/native";
import { elapsed, networkLabel } from "@/lib/text";
import { useSelection } from "@/lib/use-selection";

function label(key: string) {
  return key.replaceAll("_", " ").replace(/^./, (letter) => letter.toUpperCase()).replace(/ ms$/, " (ms)");
}

const levels: [LogLevel, string][] = [
  ["error", "Errors"],
  ["warn", "Warnings and above"],
  ["info", "Info and above"],
  ["debug", "Debug and above"],
];

const columns: Column<LogEntry>[] = [
  { key: "time", header: "Time", cell: ({ fields }) => <Timestamp value={fields.timestamp} short exact /> },
  { key: "level", header: "Level", cell: ({ fields }) => fields.level },
  { key: "what", header: "Event", cell: ({ fields }) => fields.message },
  {
    key: "took",
    header: "Took",
    align: "right",
    className: "tabular-nums",
    cell: ({ fields }) => fields.took_ms == null ? "—" : elapsed(Number(fields.took_ms)),
  },
  {
    key: "details",
    header: "Details",
    fill: true,
    className: "font-mono text-muted-foreground",
    cell: ({ fields }) =>
      String(fields.error ?? fields.detail ?? fields.problem ?? fields.address ?? fields.site ?? fields.peer ?? fields.reach ?? ""),
  },
];

export function LogsScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { generation, network, ssh, peer } = status.data;
  return <Logs key={generation} generation={generation} network={networkLabel(network, peer.networkId)} computer={ssh ?? "This computer"} />;
}

function Logs({ generation, network, computer }: { generation: number; network: string; computer: string }) {
  const [open, show] = useState(true);
  const [filter, setFilter] = useState("");
  const [paused, setPaused] = useState(false);
  const [level, setLevel] = useState<LogLevel | null>(null);
  const logs = useQuery(logsQuery(generation, paused, level));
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
          <Select aria-label="Level" value={level ?? ""} onChange={(event) => setLevel((event.target.value || null) as LogLevel | null)}>
            <option value="">All levels</option>
            {levels.map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </Select>
          <Input type="search" className="h-7 w-40 text-xs" aria-label="Filter recent entries" placeholder="Filter recent entries" value={filter} onChange={(event) => setFilter(event.target.value)} />
          <RefreshButton busy={logs.isFetching} onClick={() => void logs.refetch()} />
          <Button size="sm" variant="outline" onClick={() => setPaused(!paused)}>{paused ? "Resume" : "Pause"}</Button>
          {selected && <InspectorButton label="entry" open={open} toggle={() => show(!open)} />}
        </>
      }
      inspector={selected &&
        <Inspector open={open}>
          <InspectorSection title="Entry">
            <PropertyList rows={Object.entries(selected.fields).map(([key, value]) => [label(key),
              key === "timestamp" ? <Timestamp value={String(value)} exact /> : String(value)])} />
            <details className="mt-3 border-t pt-3 text-xs">
              <summary>Raw entry</summary>
              <pre className="mt-2 wrap-anywhere whitespace-pre-wrap select-text">{JSON.stringify(selected.fields, null, 2)}</pre>
            </details>
          </InspectorSection>
        </Inspector>
      }
    >
      {logs.isError ? (
        <EmptyState>Could not read the logs: {String(logs.error)}</EmptyState>
      ) : logs.isPending ? <EmptyState>Reading recent entries…</EmptyState> : rows.length === 0 ? (
        <EmptyState>{entries.length ? "No recent entries match this filter." : "This peer has not written anything yet."}</EmptyState>
      ) : (
        <DataTable
          label="Recent log entries"
          rememberWidthsAs="logs"
          columns={columns}
          rows={rows}
          rowKey={(entry) => entry.id}
          selectedKey={selectedKey}
          onSelect={(row) => { select(row); show(true); }}
          onContextMenu={({ fields }) => void showContextMenu([{ label: "Copy entry", action: () => copyText(JSON.stringify(fields)) }])}
        />
      )}
    </Screen>
  );
}
