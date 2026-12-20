import { useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { createContext, type ReactNode, useContext, useState } from "react";
import { openNewCrawl } from "@/app/session";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorButton, Screen } from "@/components/layout/screen";
import { Button, RefreshButton } from "@/components/ui/button";
import { Select } from "@/components/ui/select";
import { Input } from "@/components/ui/input";
import { Kbd } from "@/components/ui/kbd";
import { useStatus } from "@/features/peer/queries";
import type { PeerStatus, Scope } from "@/lib/control";
import { copyText, shortcut, showContextMenu } from "@/lib/native";
import { formatNumber } from "@/lib/text";
import { CrawlDetails, CrawlStatus, indexedCount, savedCount } from "./details";
import { useKnownPeers } from "@/features/peer/fleet";
import { Timestamp } from "@/components/timestamp";
import { PeerNames } from "./display";
import { changeHistory, type Crawl, duration, type History, historyPage, initialHistory, type SortKey, statuses, timestamp, validKey } from "./history";
import { useHistory, useRequests, useWatchCrawl } from "./queries";

function useView() {
  const [history, setHistory] = useState(initialHistory);
  const [selected, select] = useState<string | null>(null);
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
  const client = useQueryClient();
  const requests = useRequests(scope);
  const { list, crawls, checking } = useHistory(scope, requests.length > 0 || peer.activeCrawls > 0);
  const { sort } = history;
  const now = Date.now();
  const { rows, page, pages, crawl } = historyPage(crawls, history, peer.peerId, selected, now);

  function change(next: Partial<History>) {
    select(null);
    setHistory((old) => changeHistory(old, next));
  }

  function pick(key: string) {
    select(key);
    show(true);
  }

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
    column("pattern", "Pattern / key", (row) => <span className="block max-w-[36vw] truncate font-mono" title={row.pattern ?? row.id}>
      {row.pattern ?? row.id}
      {row.pattern && <span className="block truncate text-[11px] text-muted-foreground" title={row.id}>{row.id}</span>}
    </span>),
    column("status", "Status", (row) => <CrawlStatus crawl={row} />),
    column("saved", "Saved", savedCount, "right"),
    column("indexed", "Indexed", indexedCount, "right"),
    column("started", "Started", (row) => row.began ? <Timestamp value={timestamp(row.began)} short /> : "—"),
    column("updated", "Last update", (row) => row.updated ? <Timestamp value={timestamp(row.updated)} now={now} /> : "—"),
    column("duration", "Duration", (row) => duration(row, now), "right"),
  ];
  return (
    <Screen
      title="Crawls"
      subtitle={sort ? "Last known progress" : "Active first, then newest"}
      actions={
        <>
          {crawl && <InspectorButton label="crawl details" open={open} toggle={() => show(!open)} />}
          <RefreshButton busy={list.isFetching} onClick={() => void client.invalidateQueries({ queryKey: ["crawls", scope] })} />
          <Button size="sm" onClick={openNewCrawl}><Plus />New crawl<Kbd>{shortcut("N")}</Kbd></Button>
        </>
      }
      inspector={crawl &&
        <Inspector open={open}>
          <CrawlDetails key={crawl.id} crawl={crawl} scope={scope} peer={peer} now={now} stale={list.isError} />
        </Inspector>
      }
    >
      <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2 text-xs">
        <div role="group" aria-label="Crawl starters" className="flex shrink-0 rounded-md border bg-accent p-0.5">
          {[false, true].map((mine) => (
            <Button key={String(mine)} size="xs" variant="segment" aria-pressed={history.mine === mine} onClick={() => change({ mine })}>
              {mine ? "Started here" : "All crawls"}
            </Button>
          ))}
        </div>
        <Input type="search" aria-label="Search patterns or keys" placeholder="Search patterns or keys" className="h-7 min-w-28 flex-1 text-xs"
          value={history.pattern} onChange={(event) => change({ pattern: event.target.value })} />
        <Select aria-label="Status" value={history.status} onChange={(event) => change({ status: event.target.value })}>
          <option value="">All statuses</option>
          {Object.entries(statuses).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
        </Select>
      </div>
      <WatchCrawl scope={scope} watched={(key) => { setHistory(initialHistory); pick(key); }} />
      {requests.map(({ request }, i) => <div key={i} className="truncate border-b px-3 py-2 text-xs" title={request.pattern}>
        Requested <code>{request.pattern}</code>{request.from && ` from ${request.from}`}{request.limit && ` · up to ${formatNumber(request.limit)}`}
      </div>)}
      {list.isError && <p role="alert" className="border-b p-3 text-xs text-destructive-foreground select-text">
        Could not refresh crawls: {String(list.error)}{list.data && " Showing the last lookup."}
      </p>}
      {rows.length > 0 ? (
        <DataTable label="Crawls" rememberWidthsAs="crawls" rows={rows} columns={columns} rowKey={(row) => row.id}
          selectedKey={crawl?.id} onSelect={(row) => pick(row.id)}
          onContextMenu={(row) => void showContextMenu([
            { label: "Copy pattern", enabled: !!row.pattern, action: () => { if (row.pattern) copyText(row.pattern); } },
            { label: "Copy crawl key", action: () => copyText(row.id) },
          ])} />
      ) : (
        <EmptyState>{list.isPending ? "Looking up crawls…" : list.isError ? "No confirmed rows to show from this lookup."
          : checking ? "Checking progress…" : crawls.length ? "No crawls match these filters." : "Start a crawl or watch a site/name to add it to your fleet’s list."}</EmptyState>
      )}
      <div className="flex items-center justify-end gap-3 border-t px-3 py-2 text-xs">
        {(list.isFetching || checking) && <span className="mr-auto text-muted-foreground">Updating…</span>}
        <Button variant="outline" size="xs" disabled={page === 1} onClick={() => change({ page: page - 1 })}>Previous</Button>
        <span className="tabular-nums">Page {page} of {pages}</span>
        <Button variant="outline" size="xs" disabled={page === pages} onClick={() => change({ page: page + 1 })}>Next</Button>
      </div>
    </Screen>
  );
}

function WatchCrawl({ scope, watched }: { scope: Scope; watched: (key: string) => void }) {
  const [input, setInput] = useState("");
  const [invalid, setInvalid] = useState(false);
  const watch = useWatchCrawl(scope);
  return (
    <form className="flex flex-wrap items-center gap-2 border-b px-3 py-2 text-xs" onSubmit={(event) => {
      event.preventDefault();
      const key = input.trim();
      if (!validKey(key)) return setInvalid(true);
      watch.mutate(key, { onSuccess: () => watched(key) });
    }}>
      <Input aria-label="Watch site/name" placeholder="site/name" className="h-7 w-44 font-mono text-xs" value={input}
        aria-invalid={invalid} disabled={watch.isPending} onChange={(event) => {
          setInput(event.target.value);
          setInvalid(false);
          watch.reset();
        }} />
      <Button size="sm" variant="outline" disabled={watch.isPending}>{watch.isPending ? "Watching…" : "Watch crawl"}</Button>
      {invalid && <span role="alert">Enter site/name, up to 256 bytes each, with no control characters.</span>}
      {watch.isError && <span role="alert" className="text-destructive-foreground wrap-anywhere">Could not watch crawl: {String(watch.error)}</span>}
      {watch.isSuccess && <span role="status" className="wrap-anywhere">Watching {watch.variables}.{watch.data.state === "Unknown" && " Progress unknown at lookup."}</span>}
    </form>
  );
}
