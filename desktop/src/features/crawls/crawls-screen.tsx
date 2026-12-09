import { Plus } from "lucide-react";
import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Progress, StateLabel, type Tone } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import type { CrawlRequest, CrawlState } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { setNewCrawlOpen } from "./new-crawl-dialog";
import { useCrawls, useRequestCrawl } from "./queries";

const numberFormat = new Intl.NumberFormat("en");

const stateTone: Record<CrawlState, Tone> = {
  crawling: "info",
  waiting: "warning",
  paused: "warning",
  done: "success",
};

const columns: Column<CrawlRequest>[] = [
  { key: "pattern", header: "Pattern", cell: (crawl) => <span className="font-mono">{crawl.pattern}</span> },
  { key: "site", header: "Site", cell: (crawl) => <span className="text-muted-foreground">{crawl.site}</span> },
  { key: "state", header: "State", cell: (crawl) => <StateLabel tone={stateTone[crawl.state]}>{crawl.state}</StateLabel> },
  { key: "progress", header: "Progress", cell: (crawl) => <Progress value={crawl.captured} total={crawl.captured + crawl.pending} /> },
  { key: "captured", header: "Captured", align: "right", cell: (crawl) => numberFormat.format(crawl.captured) },
  { key: "pending", header: "Pending", align: "right", cell: (crawl) => numberFormat.format(crawl.pending) },
];

export function CrawlsScreen() {
  const crawls = useCrawls().data ?? [];
  const requestCrawl = useRequestCrawl();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected = crawls.find((crawl) => crawl.id === selectedId);
  const running = crawls.filter((crawl) => crawl.state === "crawling").length;

  function openMenu(crawl: CrawlRequest) {
    void showContextMenu([
      { label: "Copy Pattern", action: () => copyText(crawl.pattern) },
      "separator",
      {
        label: "Request Again",
        action: () => requestCrawl.mutate({ pattern: crawl.pattern, from: null, limit: crawl.limit }),
      },
    ]);
  }

  return (
    <Screen
      title="Crawls"
      subtitle={`${crawls.length} requests, ${running} crawling`}
      actions={
        <Button variant="ghost" size="icon-sm" onClick={() => setNewCrawlOpen(true)} title="New Crawl Request (⌘N)">
          <Plus />
        </Button>
      }
      inspector={
        <Inspector>
          {selected ? <CrawlDetails crawl={selected} /> : <EmptyState className="h-full">No crawl selected</EmptyState>}
        </Inspector>
      }
    >
      {crawls.length === 0 ? (
        <EmptyState>You have not asked for any crawls yet. Press ⌘N to ask for one.</EmptyState>
      ) : (
        <DataTable
          label="Crawl requests"
          rows={crawls}
          columns={columns}
          rowKey={(crawl) => crawl.id}
          selectedKey={selectedId}
          onSelect={(crawl) => setSelectedId(crawl.id)}
          onContextMenu={openMenu}
        />
      )}
    </Screen>
  );
}

function CrawlDetails({ crawl }: { crawl: CrawlRequest }) {
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs break-all select-text">{crawl.pattern}</p>
        <StateLabel tone={stateTone[crawl.state]}>{crawl.state}</StateLabel>
        {crawl.reason && <p className="text-xs text-muted-foreground">{crawl.reason}</p>}
      </InspectorSection>
      <InspectorSection title="Progress">
        <PropertyList
          rows={[
            ["Captured", numberFormat.format(crawl.captured)],
            ["Pending", numberFormat.format(crawl.pending)],
            ["Limit", crawl.limit === null ? "none" : numberFormat.format(crawl.limit)],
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
    </>
  );
}
