import { useQuery } from "@tanstack/react-query";
import { Copy, Mail, ShieldCheck, Users, Zap } from "lucide-react";
import { Select } from "@/components/ui/select";
import { useState } from "react";
import { joiningIn } from "@/app/session";
import { Screen, EmptyState } from "@/components/layout/screen";
import { Button, RefreshButton } from "@/components/ui/button";
import { SearchField } from "@/components/ui/input";
import { Timestamp } from "@/components/timestamp";
import { TileBar } from "@/components/tile-meters";
import { WorldMap } from "@/components/world-map";
import { InviteSomeone } from "@/features/network/invitations";
import { Heading, JoinNetwork, SetupColumn } from "@/features/network/setup";
import { useStatus } from "@/features/peer/queries";
import { control, type PeerReport as Report, type NetworkView, type Scope } from "@/lib/control";
import { copyText } from "@/lib/native";
import { useStore } from "@/lib/store";
import { amount, count, formatNumber, networkLabel } from "@/lib/text";
import {
  byPlace, display, distribution, median, names, placeName, readings, resources, unavailableReason, unknown, usage,
  type Metric, type Resource,
} from "./reports";

const note = "text-[11px] leading-relaxed text-muted-foreground";
const heading = "text-[13px] font-semibold";

export function NetworkScreen() {
  const status = useStatus();
  const joining = useStore(joiningIn);
  if (!status.isSuccess || !status.data.peer) return null;
  const { peer, generation, network } = status.data;
  if (peer.solo || joining === generation)
    return (
      <Screen
        title="Network"
        actions={peer.solo ? <InviteSomeone /> : undefined}
      >
        <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,12vh,7rem)]">
          <SetupColumn>
            <JoinNetwork
              generation={generation}
              leave={peer.solo ? undefined : () => joiningIn.set(null)}
              joined={() => joiningIn.set(null)}
            >
              <Heading>{peer.solo ? "Join a network" : "Join another network"}</Heading>
              {!peer.solo && (
                <p className="text-muted-foreground">
                  Your computers leave {network} and bring the pages they fetched. A newer invitation to {network} only
                  adds contacts.
                </p>
              )}
            </JoinNetwork>
          </SetupColumn>
        </div>
      </Screen>
    );
  return (
    <Network
      key={`${generation}/${peer.networkId}`}
      scope={{ generation, networkId: peer.networkId }}
      name={network}
      fleetId={peer.fleetId}
      removed={peer.removed}
      waiting={peer.waiting}
    />
  );
}

function Network({
  scope,
  name,
  fleetId,
  removed,
  waiting,
}: {
  scope: Scope;
  name: string;
  fleetId: string;
  removed: string[];
  waiting: string | null;
}) {
  const query = useQuery({
    queryKey: ["peer-reports", scope],
    queryFn: () => control.reports(scope),
    gcTime: 0,
    networkMode: "always",
    refetchInterval: 30_000,
    retry: false,
  });
  const excluded = new Set(removed);
  const filteredReports = query.data
    ? query.data.reports.filter((report) => !excluded.has(report.peer_id))
    : null;
  return (
    <Screen title="Network" subtitle={networkLabel(name, scope.networkId)} actions={<>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        title={`Copy network ID (${scope.networkId})`}
        onClick={() => copyText(scope.networkId)}
        className="text-muted-foreground hover:text-foreground"
      >
        <Copy className="size-3" />
        Copy network ID
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        onClick={() => joiningIn.set(scope.generation)}
        className="text-muted-foreground hover:text-foreground"
      >
        <Mail className="size-3" />
        Join another network…
      </Button>
      <InviteSomeone />
      <RefreshButton busy={query.isFetching} onClick={() => void query.refetch()} />
    </>}>
      {query.isError ? <EmptyState><p role="alert">Cannot read peer reports from the connected peer. {String(query.error)}</p></EmptyState>
        : !query.data || !filteredReports ? <EmptyState>Reading peer reports…</EmptyState>
        : <Overview view={{ ...query.data, reports: filteredReports }} fleetId={fleetId} waiting={waiting} paste={() => joiningIn.set(scope.generation)} />}
    </Screen>
  );
}

function statement(reports: Report[]) {
  return `${count(reports.length, "peer")} from ${count(new Set(reports.map((r) => r.fleet_id)).size, "person", "people")}`;
}

function GrowNetworkCard() {
  return (
    <section className="space-y-4 rounded-xl border bg-panel/60 p-5">
      <div className="space-y-1">
        <h2 className="text-base font-semibold tracking-tight text-foreground">Running on this computer only</h2>
        <p className="text-xs text-muted-foreground">
          Invite someone, or add another computer of yours at the bottom right.
        </p>
      </div>
      <div className="grid gap-3 @xl:grid-cols-3">
        <div className="space-y-1 rounded-lg border bg-background p-3">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <ShieldCheck className="size-3.5 text-info-foreground" />
            Automatic backups
          </div>
          <p className="text-[11.5px] leading-relaxed text-muted-foreground">
            A second peer keeps a durable copy of every capture and crawl.
          </p>
        </div>
        <div className="space-y-1 rounded-lg border bg-background p-3">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <Zap className="size-3.5 text-info-foreground" />
            Faster crawls
          </div>
          <p className="text-[11.5px] leading-relaxed text-muted-foreground">
            Extra peers share capture work and storage across the network.
          </p>
        </div>
        <div className="space-y-1 rounded-lg border bg-background p-3">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <Users className="size-3.5 text-info-foreground" />
            Shared corpus
          </div>
          <p className="text-[11.5px] leading-relaxed text-muted-foreground">
            Browse, run SQL and ask Agent over the same archive together.
          </p>
        </div>
      </div>
    </section>
  );
}

function Overview({ view, fleetId, waiting, paste }: { view: NetworkView; fleetId: string; waiting: string | null; paste: () => void }) {
  const [metric, map] = useState<Metric>("peers");
  const [continents, group] = useState(false);
  const [place, choose] = useState("");
  const { reports } = view;
  const isSolo = !waiting && !view.neighbours && reports.length <= 1;
  const groups = byPlace(reports, continents);
  const missing = groups.get(unknown)?.length ?? 0;
  const countryCount = new Set(reports.flatMap((r) => r.contribution.ip_country ?? [])).size;
  const selected = groups.get(place) ?? (place ? [] : reports);
  const places = [...groups.keys()].filter((key) => key !== unknown).sort((a, b) => placeName(a).localeCompare(placeName(b)));
  if (place && place !== unknown && !groups.has(place)) places.push(place);
  const boardBody = (
    <>
      <section className="space-y-2">
        <h2 className="text-sm font-semibold">
          {reports.length ? statement(reports) : "No peer reports yet"}
        </h2>
        <p className={note} role="status">
          {!waiting && !view.neighbours && "Looking for other peers. "}
          {view.catching_up && "Catching up or at the report limit. "}
          These figures are self-reported and may be incomplete. Reporting doesn’t mean a peer is online or ready to fetch.
        </p>
        <dl className="grid grid-cols-2 gap-4 pt-1 @2xl:grid-cols-4">
          <div className="space-y-0.5">
            <dt className="type-label">Known IP countries</dt>
            <dd className="type-telemetry text-[19px] font-semibold text-foreground">{countryCount}</dd>
            <dd className={`${note} type-telemetry text-[10.5px]`}>{reports.length - missing} of {reports.length} peers reported an IP country</dd>
          </div>
          {resources.map((field) => {
            const { total, values } = readings(reports, field);
            return <div key={field} className="space-y-0.5">
              <dt className="type-label">{names[field]}</dt>
              <dd className="type-telemetry text-[19px] font-semibold text-foreground">{amount(field, total)}</dd>
              <dd className={`${note} type-telemetry text-[10.5px]`}>{values.length} of {reports.length} peers reported</dd>
            </div>;
          })}
        </dl>
      </section>
      <section className="space-y-2 border-y py-3" aria-label="Map of contributions">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div role="group" aria-label="Map metric" className="flex flex-wrap sunk rounded-[7px] p-0.5">
            {(["peers", ...resources] as const).map((key) => (
              <Button key={key} size="xs" variant="segment" aria-pressed={key === metric} onClick={() => map(key)}>
                {names[key]}
              </Button>
            ))}
          </div>
          <Select aria-label="Group by" value={continents ? "continent" : "country"} onChange={(event) => {
            group(event.target.value === "continent");
            choose("");
          }}>
            <option value="country">By IP country</option><option value="continent">By continent</option>
          </Select>
        </div>
        <World {...{ groups, continents, metric, place, choose }} />
        <div className="flex flex-wrap items-center justify-between gap-2">
          <label className="flex flex-wrap items-center gap-2 font-medium">Show figures for
            <Select value={place} onChange={(event) => choose(event.target.value)}>
              <option value="">Whole network</option>
              {[...places, unknown].map((key) => {
                const group = groups.get(key) ?? [];
                return <option key={key} value={key}>{placeName(key)} · {group.length ? display(metric, readings(group, metric).total) : "No reports"}</option>;
              })}
            </Select>
          </label>
          <Button size="sm" variant="outline" aria-pressed={place === unknown} onClick={() => choose(unknown)}>Unknown · {count(missing, "peer")}</Button>
        </div>
        <p className={note}>IP country is a hint, not a person’s location or proof of where a page was fetched. Filtering doesn’t change where crawls or queries start.</p>
        <p className={note}>Map: Natural Earth · IP Geolocation by DB-IP (db-ip.com, CC BY 4.0)</p>
      </section>
      <section aria-live="polite" className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className={heading}>{placeName(place)}</h2>
          {place && <Button variant="outline" size="sm" onClick={() => choose("")}>Whole network</Button>}
        </div>
        {selected.length ? <>
          <p>{statement(selected)}</p>
          <Contributions reports={selected} />
          <Usage reports={selected} />
          <Distribution reports={selected} connected={view.connected_peer} />
          <BoardPeers reports={selected} connected={view.connected_peer} fleetId={fleetId} />
        </> : <p className={note}>No recent reports for this selection. Resource amounts are unknown.</p>}
      </section>
    </>
  );
  return (
    <div className="min-h-0 flex-1 overflow-auto text-[13px] select-text">
      <div className="@container space-y-4 px-5 py-4">
        {waiting && (
          <section role="status" className="space-y-2 rounded-xl border bg-panel/60 p-5">
            <p>{waiting}</p>
            <Button size="xs" variant="outline" onClick={paste}>
              <Mail />
              Paste an invitation
            </Button>
          </section>
        )}
        {isSolo ? (
          <>
            <GrowNetworkCard />
            <details className="space-y-3 rounded-lg border px-4 py-3">
              <summary className="cursor-default text-xs font-medium text-muted-foreground hover:text-foreground">
                This computer’s report
              </summary>
              <div className="space-y-3 pt-2">{boardBody}</div>
            </details>
          </>
        ) : (
          boardBody
        )}
      </div>
    </div>
  );
}

type WorldProps = {
  groups: Map<string, Report[]>;
  continents: boolean;
  metric: Metric;
  place: string;
  choose: (place: string) => void;
};

function World({ groups, continents, metric, place, choose }: WorldProps) {
  const amounts = new Map([...groups].filter(([id]) => id !== unknown).map(([id, reports]) => [id, readings(reports, metric).total]));
  return (
    <WorldMap
      values={amounts}
      groupBy={continents ? "continent" : "country"}
      selected={place}
      onSelect={choose}
      formatValue={(value) => display(metric, value)}
      formatLabel={placeName}
      noDataLabel="No reports"
      legendNoDataLabel="Faint: no reading"
      legendEmptyLabel="No known IP countries"
      legendZeroLabel="Outlined: zero reported"
      legendNoAmountsLabel="No known amounts"
      ariaLabel={`${names[metric]} by ${continents ? "continent" : "IP country"}. Use Show figures for to select a place.`}
    />
  );
}

function Contributions({ reports }: { reports: Report[] }) {
  return <div className="overflow-auto">
    <table className="w-full text-right text-xs whitespace-nowrap [&_td]:py-2 [&_td]:pl-5">
      <thead className="type-label [&_th]:font-medium"><tr><th className="text-left">Contribution</th><th>Total</th><th>Median per peer</th><th>Peers reporting</th></tr></thead>
      <tbody>{resources.map((field) => {
        const { total, values } = readings(reports, field);
        return <tr key={field} className="border-b">
          <th className="text-left font-medium">{names[field]}</th><td>{amount(field, total)}</td>
          <td>{amount(field, median(values))}</td><td>{values.length} of {reports.length}</td>
        </tr>;
      })}</tbody>
    </table>
  </div>;
}

function percent(fraction: number) {
  return fraction > 0 && fraction < 0.001 ? "<0.1%" : `${formatNumber(Math.round(1000 * fraction) / 10)}%`;
}

function period(durations: number[]) {
  if (!durations.length) return "Not measured yet";
  const min = Math.min(...durations);
  const max = Math.max(...durations);
  const duration = (ms: number) => ms < 1000 ? `${ms} ms` : ms < 60_000
    ? `${formatNumber(Math.round(ms / 100) / 10)} s` : `${formatNumber(Math.round(ms / 6000) / 10)} min`;
  const from = duration(min);
  const to = duration(max);
  return from === to ? from : `${from} to ${to}`;
}

function Usage({ reports }: { reports: Report[] }) {
  const { cpu, memory, stored } = usage(reports);
  return <section className="space-y-2 border-b pb-4">
    <h3 className={heading}>OWC usage</h3>
    <p className={note}>CPU and memory cover the peer process only. Each peer reports up to about 3 hours of readings with matching contributions.</p>
    {([ ["cpu_millicores", cpu], ["memory_bytes", memory] ] as const).map(([field, values]) => (
      <div key={field} className="flex flex-wrap items-baseline justify-between gap-x-3">
        <p><strong>{names[field]}</strong> · {amount(field, values.used)} used on average · {amount(field, values.contributed)} contributed
          {field === "cpu_millicores" && (cpu.fraction === null ? " · Utilisation unknown" : ` · ${percent(cpu.fraction)} of contributed core-time`)}
        </p>
        <p className={note}>{values.durations.length} of {reports.length} peers · {period(values.durations)}</p>
      </div>
    ))}
    <p><strong>Storage</strong> · {amount("disk_bytes", stored)} stored · {amount("disk_bytes", readings(reports, "disk_bytes").total)} storage offered</p>
  </section>;
}

function Distribution({ reports, connected }: { reports: Report[]; connected: string }) {
  const [field, choose] = useState<Resource>("cpu_millicores");
  const { rows, total, known, half, contributed } = distribution(reports, field, connected);
  return <section className="space-y-3 pb-5">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h3 className={heading}>Contribution by peer size</h3>
      <Select aria-label="Resource for peer sizes" value={field} onChange={(event) => choose(event.target.value as Resource)}>
        {resources.map((key) => <option key={key} value={key}>{names[key]}</option>)}
      </Select>
    </div>
    {total ? <p>It takes {count(half, "peer")} to reach half the reported total ({percent(contributed / total)}).</p>
      : <p className={note}>No share to compare: {total === null ? "no readings" : "zero reported"}.</p>}
    <p className={note}>{known} of {reports.length} peers reported. {reports.length - known} unknown.{total ? " 1 tile = 5%." : ""}</p>
    <table className="w-full text-right text-xs [&_td]:py-1.5 [&_td]:pl-2">
      <thead className="type-label [&_th]:font-medium"><tr><th className="text-left">{field === "cpu_millicores" ? "Cores" : "GiB"}</th><th>Peers</th><th>Share of {names[field]}</th></tr></thead>
      <tbody>{rows.map((row) => <tr key={row.label} className={row.connected ? "bg-accent" : undefined}>
        <th className="text-left font-normal">{row.label}{row.connected && <span className="ml-2 text-xs font-medium text-info-foreground">Connected peer</span>}</th>
        <td>{row.count}</td>
        <td className="w-2/5"><div className="flex items-center justify-end gap-2">
          {total ? <><TileBar share={row.contributed / total} />
            <span className="w-14">{percent(row.contributed / total)}</span></> : "—"}
        </div></td>
      </tr>)}</tbody>
    </table>
  </section>;
}

function BoardPeers({ reports, connected, fleetId }: { reports: Report[]; connected: string; fleetId: string }) {
  const [filter, setFilter] = useState("");
  const query = filter.trim().toLowerCase();
  const visible = query
    ? reports.filter(
        (report) =>
          report.peer_id.toLowerCase().includes(query) ||
          report.fleet_id.toLowerCase().includes(query) ||
          (report.contribution.ip_country ?? "").toLowerCase().includes(query) ||
          (report.software_version ?? "").toLowerCase().includes(query) ||
          (report.connection ?? "not known yet").includes(query) ||
          (unavailableReason(report) ?? "").toLowerCase().includes(query),
      )
    : reports;
  return (
    <details className="border-t pt-3 pb-5">
      <summary className={`${heading} cursor-default`}>
        Peers ({query ? `${visible.length} of ${reports.length}` : reports.length})
      </summary>
      <div className="mt-3 space-y-2.5">
        {(reports.length > 5 || filter !== "") && (
          <div className="flex items-center gap-2">
            <SearchField
              aria-label="Filter peers"
              placeholder="Filter by peer ID, owner, country, version, connection or status…"
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
              className="max-w-sm"
            />
            {filter !== "" && (
              <Button type="button" size="xs" variant="ghost" onClick={() => setFilter("")}>
                Clear
              </Button>
            )}
          </div>
        )}
        {visible.length === 0 ? (
          <div className="flex items-center gap-2 py-2 text-xs text-muted-foreground">
            <span>No peers match this filter.</span>
            <Button type="button" size="xs" variant="outline" onClick={() => setFilter("")}>
              Clear filter
            </Button>
          </div>
        ) : (
        <div className="overflow-auto">
          <table className="w-full text-right text-xs whitespace-nowrap [&_td]:py-1.5 [&_td]:pl-4">
            <thead className="type-label [&_th]:font-medium">
              <tr>
                <th className="text-left">Peer</th>
                <th className="pl-4 text-left">Owner</th>
                <th className="pl-4 text-left">Country</th>
                <th className="pl-4 text-left">Version</th>
                <th className="pl-4 text-left">Connection</th>
                <th>CPU</th>
                <th>Memory</th>
                <th>Storage</th>
                <th>Reported</th>
              </tr>
            </thead>
            <tbody>
              {visible.map((report) => {
                const reason = unavailableReason(report);
                return (
                <tr key={report.peer_id} className={`border-b ${report.peer_id === connected ? "bg-accent/60" : ""}`}>
                  <td className="pl-0! text-left font-mono" title={report.peer_id}>
                    <button
                      type="button"
                      onClick={() => copyText(report.peer_id)}
                      title={`Copy peer ID (${report.peer_id})`}
                      className="inline-flex items-center gap-1 hover:text-primary"
                    >
                      <span>{report.peer_id.slice(0, 12)}</span>
                      <Copy className="size-3 opacity-45" />
                    </button>
                    {report.peer_id === connected && (
                      <span className="ml-1.5 font-sans text-[11px] font-medium text-info-foreground">Connected</span>
                    )}
                    {reason && (
                      <span
                        className="ml-1.5 font-sans text-[11px] font-medium text-warning-foreground"
                        title="Does not dispatch or fetch"
                      >
                        {reason}
                      </span>
                    )}
                  </td>
                  <td className="text-left font-mono text-muted-foreground" title={report.fleet_id}>
                    <button
                      type="button"
                      onClick={() => copyText(report.fleet_id)}
                      title={`Copy fleet ID (${report.fleet_id})`}
                      className="inline-flex items-center gap-1 hover:text-foreground"
                    >
                      <span>{report.fleet_id.slice(0, 12)}</span>
                      <Copy className="size-3 opacity-45" />
                    </button>
                    {report.fleet_id === fleetId && (
                      <span className="ml-1.5 font-sans text-[11px] font-medium text-foreground">Yours</span>
                    )}
                  </td>
                  <td className="text-left">{report.contribution.ip_country ?? "—"}</td>
                  <td className="text-left font-mono text-muted-foreground">{report.software_version ?? "—"}</td>
                  <td className="text-left first-letter:uppercase">{report.connection ?? "Not known yet"}</td>
                  <td>{amount("cpu_millicores", report.contribution.cpu_millicores)}</td>
                  <td>{amount("memory_bytes", report.contribution.memory_bytes)}</td>
                  <td>{amount("disk_bytes", report.contribution.disk_bytes)}</td>
                  <td className="text-muted-foreground">
                    <Timestamp value={new Date(report.published * 1000).toISOString()} />
                  </td>
                </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        )}
      </div>
    </details>
  );
}
