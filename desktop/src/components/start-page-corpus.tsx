import { useQuery } from "@tanstack/react-query";
import { useStatus } from "@/features/peer/queries";
import { control, type Scope, type Value } from "@/lib/control";
import { count, formatNumber, networkLabel } from "@/lib/text";

export const HOSTS_OVERVIEW_SQL =
  "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 20";

const START_PAGE_HOSTS_SQL =
  "SELECT site, SUM(pages) AS pages, SUM(captures) AS captures\nFROM hosts\nGROUP BY site\nORDER BY pages DESC, site ASC\nLIMIT 50";

export type CorpusSite = {
  site: string;
  pages: number;
  captures: number;
};

type HostsSummary = {
  sites: CorpusSite[];
  totalPages: number;
  totalCaptures: number;
  truncated: boolean;
};

export type StartPageCorpus = {
  network: string | null;
  boardPeers: number | null;
  solo: boolean;
  hosts: HostsSummary | null;
  siteCount: number;
  pageCount: number | null;
  sitesTruncated: boolean;
};

export type BrowseCorpusChip = {
  key: string;
  query: string;
  label: string;
  meta: string | null;
  title: string;
};

export type AgentCorpusChip = {
  key: string;
  label: string;
  prompt: string;
  title: string;
};

function numericValue(value: Value | undefined): number {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return 0;
}

function parseHostsSummary(columns: string[], rows: Value[][]): HostsSummary | null {
  const siteIdx = columns.indexOf("site");
  const pagesIdx = columns.indexOf("pages");
  const capturesIdx = columns.indexOf("captures");
  if (siteIdx < 0 || pagesIdx < 0) return null;

  const sites: CorpusSite[] = [];
  let totalPages = 0;
  let totalCaptures = 0;

  for (const row of rows) {
    const rawSite = row[siteIdx];
    const site = typeof rawSite === "string" ? rawSite.trim() : "";
    if (!site) continue;
    const pages = Math.max(0, Math.trunc(numericValue(row[pagesIdx])));
    const captures = capturesIdx >= 0 ? Math.max(0, Math.trunc(numericValue(row[capturesIdx]))) : pages;
    if (pages === 0 && captures === 0) continue;
    sites.push({ site, pages, captures });
    totalPages += pages;
    totalCaptures += captures;
  }

  return {
    sites,
    totalPages,
    totalCaptures,
    truncated: rows.length >= 50,
  };
}

export function useStartPageCorpus(scope: Scope, enabled: boolean): StartPageCorpus {
  const status = useStatus();
  const peer = status.data?.peer ?? null;

  const hostsQuery = useQuery({
    queryKey: ["start-page", "corpus-sites", scope],
    queryFn: async ({ signal }) => {
      const answer = await control.sql(START_PAGE_HOSTS_SQL, signal, scope);
      return parseHostsSummary(answer.columns, answer.rows);
    },
    enabled: enabled && typeof control.sql === "function",
    networkMode: "always",
    staleTime: 30_000,
    retry: false,
  });

  const hosts = hostsQuery.data ?? null;
  const siteCount = hosts ? hosts.sites.length : 0;
  const pageCount = hosts && hosts.sites.length > 0 ? hosts.totalPages : null;

  return {
    network: status.data?.network && peer ? networkLabel(status.data.network, peer.networkId) : null,
    boardPeers: peer?.boardPeers ?? null,
    solo: Boolean(peer?.solo),
    hosts,
    siteCount,
    pageCount,
    sitesTruncated: hosts?.truncated ?? false,
  };
}

export function buildBrowseCorpusChips(corpus: StartPageCorpus): BrowseCorpusChip[] {
  if (!corpus.hosts || corpus.hosts.sites.length === 0) return [];
  return corpus.hosts.sites.slice(0, 3).map((item) => ({
    key: `site:${item.site}`,
    query: `site:${item.site}`,
    label: item.site,
    meta: formatNumber(item.pages),
    title: `Browse site:${item.site} (${count(item.pages, "page")})`,
  }));
}

export function buildAgentCorpusChips(corpus: StartPageCorpus): AgentCorpusChip[] {
  const topSite = corpus.hosts?.sites[0]?.site ?? null;
  const secondSite = corpus.hosts?.sites[1]?.site ?? null;
  if (!topSite) return [];

  const chips: AgentCorpusChip[] = [
    {
      key: `summarise:${topSite}`,
      label: `Summarise ${topSite}`,
      prompt: `Summarise what has been captured on ${topSite}`,
      title: `Summarise what has been captured on ${topSite}`,
    },
  ];

  if (secondSite) {
    chips.push({
      key: `explore:${secondSite}`,
      label: `Explore ${secondSite}`,
      prompt: `Summarise what has been captured on ${secondSite}`,
      title: `Summarise what has been captured on ${secondSite}`,
    });
  }

  if (corpus.siteCount > 1) {
    const label = corpus.sitesTruncated
      ? "Compare captured sites"
      : `Compare ${count(corpus.siteCount, "site")}`;
    chips.push({
      key: "compare-sites",
      label,
      prompt: "Chart captured pages and freshness across captured sites",
      title: "Chart captured pages and freshness across captured sites",
    });
  } else {
    chips.push({
      key: "chart-pages",
      label: "Chart pages by site",
      prompt: "Chart captured pages by site",
      title: "Chart captured pages by site",
    });
  }

  return chips.slice(0, 3);
}

export function CorpusTelemetry({
  corpus,
  onOpenNetwork,
  onOpenCorpusSql,
}: {
  corpus: StartPageCorpus;
  onOpenNetwork: () => void;
  onOpenCorpusSql: () => void;
}) {
  const corpusSummary =
    corpus.pageCount !== null
      ? `${corpus.sitesTruncated ? `${formatNumber(corpus.siteCount)}+ sites` : count(corpus.siteCount, "site")} · ${count(corpus.pageCount, "page")}`
      : null;

  const hasNetworkInfo = !corpus.solo && (Boolean(corpus.network) || corpus.boardPeers !== null);
  const hasAnyItem = hasNetworkInfo || Boolean(corpusSummary);

  if (!hasAnyItem) return <div className="mb-5" />;

  return (
    <div
      aria-label="Corpus overview"
      className="type-telemetry mb-7 flex flex-wrap items-center justify-center gap-x-2.5 gap-y-1.5 text-[11px] text-muted-foreground"
    >
      {!corpus.solo && (
        <>
          {corpus.network && (
            <button
              type="button"
              onClick={onOpenNetwork}
              title="Open Network"
              className="inline-flex cursor-default items-center gap-1.5 font-sans text-[11.5px] tracking-normal text-muted-foreground transition-colors hover:text-foreground"
            >
              <span aria-hidden="true" className="relative top-[0.5px] inline-block size-1.5 shrink-0 rounded-[1.5px] bg-success opacity-85" />
              <span>{corpus.network}</span>
            </button>
          )}

          {corpus.boardPeers !== null && (
            <>
              {corpus.network && <span aria-hidden="true" className="h-2.5 w-px bg-border" />}
              <button
                type="button"
                onClick={onOpenNetwork}
                title="Open Network"
                className="inline-flex cursor-default items-center text-muted-foreground transition-colors hover:text-foreground"
              >
                {count(corpus.boardPeers, "peer")}
              </button>
            </>
          )}
        </>
      )}

      {corpusSummary && (
        <>
          {hasNetworkInfo && (
            <span aria-hidden="true" className="h-2.5 w-px bg-border" />
          )}
          <button
            type="button"
            onClick={onOpenCorpusSql}
            title="Inspect hosts in SQL"
            className="inline-flex cursor-default items-center text-muted-foreground transition-colors hover:text-foreground"
          >
            {corpusSummary}
          </button>
        </>
      )}
    </div>
  );
}
