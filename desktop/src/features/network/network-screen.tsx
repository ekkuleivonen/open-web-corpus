import { useQuery } from "@tanstack/react-query";
import { RefreshCw } from "lucide-react";
import { useState } from "react";
import { Screen, EmptyState } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { useStatus } from "@/features/peer/queries";
import { control, type ContributionReport as Report, type NetworkView, type Scope } from "@/lib/control";
import { amount, count, formatNumber } from "@/lib/text";
import {
  byPlace, countries, display, distribution, median, names, placeName, readings, resources, unknown, usage,
  type Metric, type Resource,
} from "./reports";

const select = "max-w-full rounded-md border bg-background px-2 py-1.5 text-xs font-medium";
const note = "text-xs leading-relaxed text-muted-foreground";
const heading = "text-base font-semibold";

export function NetworkScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { peer, generation, network } = status.data;
  return <Network key={`${generation}/${peer.networkId}`} scope={{ generation, networkId: peer.networkId }} name={network} removed={peer.removed} />;
}

function Network({ scope, name, removed }: { scope: Scope; name: string; removed: string[] }) {
  const query = useQuery({
    queryKey: ["contribution-reports", scope],
    queryFn: () => control.reports(scope),
    gcTime: 0,
    networkMode: "always",
    refetchInterval: 30_000,
    retry: false,
  });
  const excluded = new Set(removed);
  return (
    <Screen title="Network" subtitle={name} actions={
      <Button variant="ghost" size="sm" disabled={query.isFetching} onClick={() => void query.refetch()}>
        <RefreshCw />Refresh
      </Button>
    }>
      {query.isError ? <EmptyState><p role="alert">Cannot read contribution reports from the connected peer. {String(query.error)}</p></EmptyState>
        : !query.data ? <EmptyState>Reading contribution reports…</EmptyState>
        : <Overview view={{ ...query.data, reports: query.data.reports.filter((report) => !excluded.has(report.peer_id)) }} />}
    </Screen>
  );
}

function statement(reports: Report[]) {
  return `${count(reports.length, "peer")} from ${count(new Set(reports.map((r) => r.fleet_id)).size, "fleet")}`;
}

function Overview({ view }: { view: NetworkView }) {
  const [metric, map] = useState<Metric>("peers");
  const [continents, group] = useState(false);
  const [place, choose] = useState("");
  const { reports } = view;
  const groups = byPlace(reports, continents);
  const missing = groups.get(unknown)?.length ?? 0;
  const countryCount = new Set(reports.flatMap((r) => r.contribution.ip_country ?? [])).size;
  const selected = groups.get(place) ?? (place ? [] : reports);
  const places = [...groups.keys()].filter((key) => key !== unknown).sort((a, b) => placeName(a).localeCompare(placeName(b)));
  if (place && place !== unknown && !groups.has(place)) places.push(place);
  return (
    <div className="min-h-0 flex-1 overflow-auto text-[13px] tabular-nums select-text">
      <div className="@container mx-auto max-w-5xl space-y-5 p-5">
        <section className="space-y-3">
          <h2 className="text-xl font-semibold tracking-tight">
            {reports.length ? `${statement(reports)} reported in the last 6 hours` : "No reports from the last 6 hours yet"}
          </h2>
          <p className={note} role="status">
            {!view.neighbours && "Looking for other peers. "}
            {view.catching_up && "Catching up or at the report limit. "}
            These figures are self-reported and may be incomplete. Reporting doesn’t mean a peer is online or ready to fetch.
          </p>
          <dl className="grid grid-cols-2 gap-4 @2xl:grid-cols-4">
            <div>
              <dt>Known IP countries</dt><dd className="text-2xl font-semibold">{countryCount}</dd>
              <dd className={note}>{reports.length - missing} of {reports.length} peers reported an IP country</dd>
            </div>
            {resources.map((field) => {
              const { total, values } = readings(reports, field);
              return <div key={field}>
                <dt>{names[field]}</dt><dd className="text-2xl font-semibold">{amount(field, total)}</dd>
                <dd className={note}>{values.length} of {reports.length} peers reported</dd>
              </div>;
            })}
          </dl>
        </section>
        <section className="space-y-3 border-y py-4" aria-label="Map of contributions">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div role="group" aria-label="Map metric" className="flex flex-wrap gap-1">
              {(["peers", "fetching", ...resources] as const).map((key) => (
                <Button key={key} size="sm" variant={key === metric ? "default" : "ghost"} aria-pressed={key === metric} onClick={() => map(key)}>
                  {names[key]}
                </Button>
              ))}
            </div>
            <select className={select} aria-label="Group by" value={continents ? "continent" : "country"} onChange={(event) => {
              group(event.target.value === "continent");
              choose("");
            }}>
              <option value="country">By IP country</option><option value="continent">By continent</option>
            </select>
          </div>
          <World {...{ groups, continents, metric, place, choose }} />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="flex flex-wrap items-center gap-2 font-medium">Show figures for
              <select className={select} value={place} onChange={(event) => choose(event.target.value)}>
                <option value="">Whole network</option>
                {[...places, unknown].map((key) => {
                  const group = groups.get(key) ?? [];
                  return <option key={key} value={key}>{placeName(key)} · {group.length ? display(metric, readings(group, metric).total) : "No reports"}</option>;
                })}
              </select>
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
            <p>{statement(selected)} · {readings(selected, "fetching").total} with fetching enabled</p>
            <Contributions reports={selected} />
            <Usage reports={selected} />
            <Distribution reports={selected} connected={view.connected_peer} />
          </> : <p className={note}>No recent reports for this selection. Resource amounts are unknown.</p>}
        </section>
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
  const maximum = Math.max(0, ...[...amounts.values()].map((value) => value ?? 0));
  const tint = (value: number) => `color-mix(in srgb, var(--info-foreground) ${22 + 78 * (maximum ? value / maximum : 0)}%, var(--background))`;
  return <>
    <svg className="mx-auto block w-full max-w-3xl" viewBox="0 0 2000 1060" role="img" aria-label={`${names[metric]} by ${continents ? "continent" : "IP country"}. Use Show figures for to select a place.`}>
      {Object.entries(countries).map(([id, [continent, path]]) => {
        if (!path) return null;
        const key = continents ? continent : id;
        const value = amounts.get(key);
        const active = key === place;
        return <path key={id} d={path} fillRule="evenodd"
          fill={value == null ? "color-mix(in srgb, var(--foreground) 11%, var(--background))" : tint(value)}
          stroke={active ? "var(--foreground)" : "var(--background)"} strokeWidth={active ? 4 : 1.6}
          className={value !== undefined ? "cursor-pointer hover:stroke-foreground" : undefined}
          onClick={value !== undefined ? () => choose(key) : undefined}>
          <title>{placeName(key)} · {value === undefined ? "No reports" : display(metric, value)}</title>
        </path>;
      })}
    </svg>
    <div className={`flex flex-wrap items-center justify-between gap-2 ${note}`}>
      <span>Grey: no reading</span>
      {!amounts.size ? "No known IP countries" : !maximum ? ([...amounts.values()].some((n) => n === 0) ? "Blue: zero reported" : "No known amounts") :
        <span className="flex items-center gap-2">0<span className="h-2 w-24 rounded-xs" style={{ background: `linear-gradient(to right, ${tint(0)}, ${tint(maximum)})` }} />{display(metric, maximum)}</span>}
    </div>
  </>;
}

function Contributions({ reports }: { reports: Report[] }) {
  return <div className="overflow-auto">
    <table className="w-full text-right whitespace-nowrap [&_td]:py-2 [&_td]:pl-5">
      <thead className={note}><tr><th className="text-left">Contribution</th><th>Total</th><th>Median per peer</th><th>Peers reporting</th></tr></thead>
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
  const duration = (ms: number) => ms < 60_000 ? `${formatNumber(ms / 1000)} s` : `${formatNumber(Math.round(ms / 6000) / 10)} min`;
  return min === max ? duration(min) : `${duration(min)} to ${duration(max)}`;
}

function Usage({ reports }: { reports: Report[] }) {
  const { cpu, memory, stored } = usage(reports);
  return <section className="space-y-2 border-b pb-4">
    <h3 className={heading}>OWC usage</h3>
    <p className={note}>CPU and memory cover the peer process, not separate parser processes. Each peer reports up to about 3 hours of readings with matching contributions.</p>
    {([ ["cpu_millicores", cpu], ["memory_bytes", memory] ] as const).map(([field, values]) => (
      <div key={field} className="flex flex-wrap items-baseline justify-between gap-x-3">
        <p><strong>{names[field]}</strong> · {amount(field, values.used)} used on average · {amount(field, values.contributed)} contributed
          {field === "cpu_millicores" && (cpu.fraction === null ? " · Utilisation unknown" : ` · ${percent(cpu.fraction)} of contributed core-time`)}
        </p>
        <p className={note}>{values.durations.length} of {reports.length} peers · {period(values.durations)}</p>
      </div>
    ))}
    <p><strong>Storage</strong> · {amount("disk_bytes", stored)} stored · {amount("disk_bytes", readings(reports, "disk_bytes").total)} additional storage</p>
  </section>;
}

function Distribution({ reports, connected }: { reports: Report[]; connected: string }) {
  const [field, choose] = useState<Resource>("cpu_millicores");
  const { rows, total, known, half, contributed } = distribution(reports, field, connected);
  return <section className="space-y-3 pb-5">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h3 className={heading}>Contribution by peer size</h3>
      <select className={select} aria-label="Resource for peer sizes" value={field} onChange={(event) => choose(event.target.value as Resource)}>
        {resources.map((key) => <option key={key} value={key}>{names[key]}</option>)}
      </select>
    </div>
    {total ? <p>It takes {count(half, "peer")} to reach half the reported total ({percent(contributed / total)}).</p>
      : <p className={note}>No share to compare: {total === null ? "no readings" : "zero reported"}.</p>}
    <p className={note}>{known} of {reports.length} peers reported. {reports.length - known} unknown.</p>
    <table className="w-full text-right [&_td]:py-1.5 [&_td]:pl-2">
      <thead className={note}><tr><th className="text-left">{field === "cpu_millicores" ? "Cores" : "GiB"}</th><th>Peers</th><th>Share of {names[field]}</th></tr></thead>
      <tbody>{rows.map((row) => <tr key={row.label} className={row.connected ? "bg-accent" : undefined}>
        <th className="text-left font-normal">{row.label}{row.connected && <span className="ml-2 text-xs font-medium text-info-foreground">Connected peer</span>}</th>
        <td>{row.count}</td>
        <td className="w-2/5"><div className="flex items-center justify-end gap-2">
          {total ? <><div className="h-2 flex-1 rounded-sm bg-muted"><div className="h-full rounded-sm bg-info" style={{width: `${100 * row.contributed / total}%`}} /></div>
            <span className="w-14">{percent(row.contributed / total)}</span></> : "—"}
        </div></td>
      </tr>)}</tbody>
    </table>
  </section>;
}
