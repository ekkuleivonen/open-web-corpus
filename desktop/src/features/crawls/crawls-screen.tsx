import { useNavigate } from "@tanstack/react-router";
import { Plus, SquareTerminal } from "lucide-react";
import { Breakable } from "@/components/breakable";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { StateLabel, type Tone } from "@/components/state-dot";
import { TileProgress } from "@/components/tile-progress";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import type { CrawlRequest, CrawlState } from "@/lib/control";
import { copyText, shortcut, showContextMenu } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { openNewCrawl, openQuery } from "@/app/session";
import { siteQuery } from "@/features/query/sql-templates";
import { useSelection } from "@/lib/use-selection";
import { useCrawls, useRequestCrawl } from "./queries";

const stateTone: Record<CrawlState, Tone> = {
  crawling: "info",
  waiting: "idle",
  paused: "warning",
  done: "success",
};

const columns: Column<CrawlRequest>[] = [
  { key: "pattern", header: "Pattern", cell: (crawl) => <span className="font-mono">{crawl.pattern}</span> },
  { key: "site", header: "Site", cell: (crawl) => <span className="text-muted-foreground">{crawl.site}</span> },
  { key: "state", header: "State", cell: (crawl) => <StateLabel tone={stateTone[crawl.state]}>{crawl.state}</StateLabel> },
  {
    key: "progress",
    header: "Progress",
    cell: (crawl) => (
      <TileProgress value={crawl.captured} total={crawl.captured + crawl.pending} working={crawl.state === "crawling"} />
    ),
  },
  { key: "captured", header: "Captured", align: "right", cell: (crawl) => formatNumber(crawl.captured) },
  { key: "pending", header: "Pending", align: "right", cell: (crawl) => formatNumber(crawl.pending) },
];

export function CrawlsScreen() {
  const crawlsQuery = useCrawls();
  const crawls = crawlsQuery.data ?? [];
  const requestCrawl = useRequestCrawl();
  const navigate = useNavigate();
  const { selected, selectedKey, select } = useSelection(crawls, (crawl) => crawl.id);
  const running = crawls.filter((crawl) => crawl.state === "crawling").length;

  const querySite = (crawl: CrawlRequest) => {
    openQuery(siteQuery(crawl.site));
    void navigate({ to: "/" });
  };
  const requestAgain = (crawl: CrawlRequest) => requestCrawl.mutate({ pattern: crawl.pattern, from: null, limit: crawl.limit });

  function openMenu(crawl: CrawlRequest) {
    void showContextMenu([
      { label: "Query this site", action: () => querySite(crawl) },
      { label: "Request again", action: () => requestAgain(crawl) },
      "separator",
      { label: "Copy pattern", action: () => copyText(crawl.pattern) },
    ]);
  }

  return (
    <Screen
      title="Crawls"
      subtitle={`${count(crawls.length, "request")}, ${formatNumber(running)} crawling`}
      actions={
        <Button variant="outline" size="sm" onClick={openNewCrawl}>
          <Plus />
          New crawl
          <Kbd>{shortcut("N")}</Kbd>
        </Button>
      }
      inspector={
        <Inspector>
          {selected ? (
            <CrawlDetails crawl={selected} onQuery={() => querySite(selected)} onRequestAgain={() => requestAgain(selected)} />
          ) : (
            <EmptyState className="h-full">No crawl selected</EmptyState>
          )}
        </Inspector>
      }
    >
      {crawlsQuery.isError ? (
        <EmptyState>Could not read your crawl requests: {crawlsQuery.error.message}</EmptyState>
      ) : crawlsQuery.isPending ? null : crawls.length === 0 ? (
        <EmptyState>You have not asked for any crawls yet. Press {shortcut("N")} to ask for one.</EmptyState>
      ) : (
        <DataTable
          label="Crawl requests"
          rememberWidthsAs="crawls"
          rows={crawls}
          columns={columns}
          rowKey={(crawl) => crawl.id}
          selectedKey={selectedKey}
          onSelect={select}
          onContextMenu={openMenu}
        />
      )}
    </Screen>
  );
}

type CrawlDetailsProps = {
  crawl: CrawlRequest;
  onQuery: () => void;
  onRequestAgain: () => void;
};

function CrawlDetails({ crawl, onQuery, onRequestAgain }: CrawlDetailsProps) {
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs select-text">
          <Breakable text={crawl.pattern} />
        </p>
        <StateLabel tone={stateTone[crawl.state]}>{crawl.state}</StateLabel>
        {crawl.reason && <p className="text-xs text-muted-foreground">{crawl.reason}</p>}
      </InspectorSection>
      <InspectorSection title="Progress">
        <TileProgress value={crawl.captured} total={crawl.captured + crawl.pending} working={crawl.state === "crawling"} />
        <PropertyList
          rows={[
            ["Captured", formatNumber(crawl.captured)],
            ["Pending", formatNumber(crawl.pending)],
            ["Limit", crawl.limit === null ? "none" : formatNumber(crawl.limit)],
          ]}
        />
      </InspectorSection>
      <InspectorSection title="Request">
        <PropertyList
          rows={[
            ["Site", crawl.site],
            ["Requested", crawl.requestedAt],
          ]}
        />
      </InspectorSection>
      <InspectorSection>
        <div className="space-y-2">
          <Button variant="outline" size="sm" className="w-full" onClick={onQuery}>
            <SquareTerminal />
            Query this site
          </Button>
          <Button variant="ghost" size="sm" className="w-full" onClick={onRequestAgain}>
            Request again
          </Button>
        </div>
      </InspectorSection>
    </>
  );
}
