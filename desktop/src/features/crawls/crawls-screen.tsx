import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { createContext, type ReactNode, useContext, useEffect, useState } from "react";
import { openNewCrawl } from "@/app/session";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorButton, Screen } from "@/components/layout/screen";
import { Button, RefreshButton } from "@/components/ui/button";
import { Select } from "@/components/ui/select";
import { Input } from "@/components/ui/input";
import { Kbd } from "@/components/ui/kbd";
import { useStatus } from "@/features/peer/queries";
import { control, type PeerStatus, type Scope } from "@/lib/control";
import { copyText, shortcut, showContextMenu } from "@/lib/native";
import { formatNumber } from "@/lib/text";
import { CrawlDetails, CrawlStatus, duration } from "./details";
import { useKnownPeers } from "@/features/peer/fleet";
import { Timestamp } from "@/components/timestamp";
import { PeerNames } from "./display";
import { changeHistory, type Crawl, type History, initialHistory, type SortKey, statuses } from "./history";
import { historyQuery, useRequests } from "./queries";

function useView() {
  const [history, setHistory] = useState(initialHistory);
  const [selected, select] = useState<Crawl | null>(null);
  return { history, setHistory, selected, select };
}

const View = createContext<ReturnType<typeof useView> | null>(null);

export function CrawlView({ children }: { children: ReactNode }) {
  const view = useView();
  return <View.Provider value={view}>{children}</View.Provider>;
}

export function CrawlsScreen() {
  const known = useKnownPeers(useQueryClient());
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const { generation, peer } = status.data;
  const scope = { generation, networkId: peer.networkId };
  const name = (peerId: string) => known({ ...scope, fleetId: peer.fleetId, peerId })?.data?.profile.name;
  return <PeerNames.Provider value={name}><Crawls peer={peer} scope={scope} /></PeerNames.Provider>;
}

function Crawls({ peer, scope }: { peer: PeerStatus; scope: Scope }) {
  const { history, setHistory, selected, select } = useContext(View)!;
  const [open, show] = useState(true);
  const [search, setSearch] = useState(history.pattern);
  const requests = useRequests(scope);
  const query = useQuery(historyQuery(scope, peer.fleetId, history, requests.length > 0 || peer.activeCrawls > 0));
  const rows = query.data?.rows ?? [];
  const current = rows.find((row) => row.id === selected?.id);
  const crawl = current ?? selected;
  const { sort, page } = history;
  const now = Date.now();

  useEffect(() => {
    if (current) select(current);
  }, [current, select]);

  function change(next: Partial<History>) {
    select(null);
    setHistory((old) => changeHistory(old, next));
  }

  useEffect(() => {
    if (search.trim() === history.pattern) return;
    const timer = setTimeout(() => change({ pattern: search.trim() }), 300);
    return () => clearTimeout(timer);
  }, [search, history.pattern]);

  function column(key: SortKey, header: string, cell: Column<Crawl>["cell"], align?: "right"): Column<Crawl> {
    return {
      key, header, cell, align, fill: key === "pattern",
      sort: {
        direction: sort?.key !== key ? undefined : sort.descending ? "descending" : "ascending",
        toggle: () => change({ sort: { key, descending: sort?.key === key && !sort.descending } }),
      },
    };
  }
  const columns = [
    column("pattern", "Pattern", (row) => <span className="block min-w-32 truncate font-mono" title={row.pattern}>{row.pattern}</span>),
    column("status", "Status", (row) => <CrawlStatus status={row.status} />),
    column("saved", "Saved", (row) => formatNumber(row.saved), "right"),
    column("indexed", "Indexed", (row) => formatNumber(row.indexed), "right"),
    column("started", "Started (local)", (row) => <Timestamp value={row.started} short />),
    column("updated", "Last update", (row) => <Timestamp value={row.updated} now={now} />),
    column("duration", "Duration", (row) => duration(row, now), "right"),
  ];
  return (
    <Screen
      title="Crawls"
      subtitle={sort ? "Last known progress" : "Active first, then newest"}
      actions={
        <>
          {crawl && <InspectorButton label="crawl details" open={open} toggle={() => show(!open)} />}
          <RefreshButton busy={query.isFetching} onClick={() => void query.refetch()} />
          <Button size="sm" onClick={openNewCrawl}><Plus />New crawl<Kbd>{shortcut("N")}</Kbd></Button>
        </>
      }
      inspector={crawl &&
        <Inspector open={open}>
          <CrawlDetails key={crawl.id} crawl={crawl} scope={scope} peer={peer} now={now} stale={!current || query.isError} />
        </Inspector>
      }
    >
      <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2 text-xs">
        <div role="group" aria-label="Crawl starters" className="flex shrink-0 rounded-md border bg-accent p-0.5">
          {[false, true].map((mine) => (
            <button key={String(mine)} aria-pressed={history.mine === mine} onClick={() => change({ mine })}
              className="rounded-md px-2 py-1 text-muted-foreground aria-pressed:bg-panel aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-sm">
              {mine ? "My crawls" : "All crawls"}
            </button>
          ))}
        </div>
        <Input type="search" aria-label="Search patterns" placeholder="Search patterns" className="h-7 min-w-28 flex-1 text-xs"
          value={search} onChange={(event) => setSearch(event.target.value)} />
        <Select aria-label="Status" value={history.status} onChange={(event) => change({ status: event.target.value })}>
          <option value="">All statuses</option>
          {statuses.map((status) => <option key={status}>{status}</option>)}
        </Select>
      </div>
      {requests.map((request) => <ActiveRequest key={request.id} {...request} />)}
      {query.isError && <p role="alert" className="border-b p-3 text-xs text-destructive-foreground select-text">
        Could not refresh crawls: {String(query.error)}{query.data && " Showing the last lookup."}
      </p>}
      {query.data?.incomplete && <p role="status" className="border-b p-3 text-xs text-warning-foreground">
        Incomplete lookup. Some crawls or more recent progress may be missing.
      </p>}
      {rows.length > 0 ? (
        <DataTable label="Crawls" rememberWidthsAs="crawls" rows={rows} columns={columns} rowKey={(row) => row.id}
          selectedKey={crawl?.id} onSelect={(row) => { select(row); show(true); }}
          onContextMenu={(row) => void showContextMenu([
            { label: "Copy pattern", action: () => copyText(row.pattern) },
            { label: "Copy crawl ID", action: () => copyText(row.id) },
          ])} />
      ) : (
        <EmptyState>{query.isPending ? "Looking up crawls…" : query.isError || query.data?.incomplete
          ? "No confirmed rows to show from this lookup." : "No crawls match this page and its filters."}</EmptyState>
      )}
      <div className="flex items-center justify-end gap-3 border-t px-3 py-2 text-xs">
        {query.isFetching && <span className="mr-auto text-muted-foreground">Updating…</span>}
        <Button variant="outline" size="xs" disabled={page === 1} onClick={() => change({ page: page - 1 })}>Previous</Button>
        <span className="tabular-nums">Page {page}</span>
        <Button variant="outline" size="xs" disabled={!query.data?.more} onClick={() => change({ page: page + 1 })}>Next</Button>
      </div>
    </Screen>
  );
}

function ActiveRequest({ id, scope, request }: Parameters<typeof control.requestCrawl>[0]) {
  const cancel = useMutation({ mutationFn: () => control.cancelCrawl(scope.generation, id), networkMode: "always" });
  return (
    <div className="flex items-center gap-2 border-b px-3 py-2 text-xs">
      <span className="min-w-0 flex-1 truncate" title={request.pattern}>
        This app requested <code>{request.pattern}</code>{request.from && ` from ${request.from}`}{request.limit && ` · up to ${formatNumber(request.limit)}`}
      </span>
      <Button size="xs" variant="destructive-outline" onClick={() => cancel.mutate()} disabled={cancel.isPending || cancel.isSuccess}>
        {cancel.isSuccess ? "Cancellation requested" : "Cancel request"}
      </Button>
    </div>
  );
}
