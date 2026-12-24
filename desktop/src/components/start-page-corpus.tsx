import { useQuery } from "@tanstack/react-query";
import { useId } from "react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { useStatus } from "@/features/peer/queries";
import { control, type Scope, type Value } from "@/lib/control";
import { count, formatNumber, networkLabel } from "@/lib/text";

export const HOSTS_OVERVIEW_SQL =
  "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 20";

const START_PAGE_HOSTS_SQL =
  "SELECT site, SUM(pages) AS pages, SUM(captures) AS captures\nFROM hosts\nGROUP BY site\nORDER BY pages DESC, site ASC\nLIMIT 50";

const MATRIX_COLS = 27;
const MATRIX_ROWS = 7;
const MATRIX_STEP = 11;
const MATRIX_CELL = 3;
const MATRIX_WIDTH = (MATRIX_COLS - 1) * MATRIX_STEP + MATRIX_CELL;
const MATRIX_HEIGHT = (MATRIX_ROWS - 1) * MATRIX_STEP + MATRIX_CELL;

const MATRIX_CELLS = Array.from({ length: MATRIX_COLS * MATRIX_ROWS }, (_, index) => {
  const col = index % MATRIX_COLS;
  const row = Math.floor(index / MATRIX_COLS);
  const x = col * MATRIX_STEP;
  const y = row * MATRIX_STEP;
  const scatter = ((index * 7919 + 131) % 97) / 97;
  const inLogoCore = col >= 8 && col <= 18 && row >= 2 && row <= 4;
  const baseOpacity = inLogoCore
    ? scatter > 0.72
      ? 0.085
      : 0.04
    : scatter > 0.78
      ? 0.18
      : scatter > 0.48
        ? 0.11
        : 0.055;
  return { x, y, opacity: baseOpacity };
});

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

const SHIMMER_LAYERS = Array.from({ length: 16 }, (_, layer) => ({
  seconds: 3.5 + ((layer * 7) % 16) * 0.31,
  head: ((layer * 5) % 16) * 0.93,
  cells: MATRIX_CELLS.flatMap((cell, index) => {
    if (((index * 4481 + 53) % 101) % 16 !== layer) return [];
    const column = (index % MATRIX_COLS) - (MATRIX_COLS - 1) / 2;
    const row = Math.floor(index / MATRIX_COLS) - (MATRIX_ROWS - 1) / 2;
    const fade = Math.max(0, 1 - (column / (MATRIX_COLS / 2)) ** 2 - (row / (MATRIX_ROWS / 2 + 0.3)) ** 2);
    const scatter = ((index * 7919 + 131) % 97) / 97;
    return [{ x: cell.x, y: cell.y, opacity: fade * (0.06 + scatter * 0.26) }];
  }),
}));

export function StartPageMark() {
  const id = useId();
  const gradientId = `${id}-fade`;
  const maskId = `${id}-mask`;

  return (
    <div className="relative mb-3.5 flex items-center justify-center py-3">
      <svg
        aria-hidden="true"
        viewBox={`0 0 ${MATRIX_WIDTH} ${MATRIX_HEIGHT}`}
        width={MATRIX_WIDTH}
        height={MATRIX_HEIGHT}
        className="pointer-events-none absolute top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2 text-foreground select-none"
      >
        <defs>
          <radialGradient id={gradientId} cx="50%" cy="50%" r="54%" fx="50%" fy="50%">
            <stop offset="0%" stopColor="white" stopOpacity="0.95" />
            <stop offset="52%" stopColor="white" stopOpacity="0.72" />
            <stop offset="100%" stopColor="white" stopOpacity="0" />
          </radialGradient>
          <mask id={maskId}>
            <rect width={MATRIX_WIDTH} height={MATRIX_HEIGHT} fill={`url(#${gradientId})`} />
          </mask>
        </defs>
        <g mask={`url(#${maskId})`} fill="currentColor">
          {MATRIX_CELLS.map((cell, index) => (
            <rect
              key={index}
              x={cell.x}
              y={cell.y}
              width={MATRIX_CELL}
              height={MATRIX_CELL}
              rx={0.85}
              opacity={cell.opacity}
            />
          ))}
        </g>
      </svg>
      {SHIMMER_LAYERS.map(({ seconds, head, cells }, layer) => (
        <svg
          key={layer}
          aria-hidden="true"
          viewBox={`0 0 ${MATRIX_WIDTH} ${MATRIX_HEIGHT}`}
          width={MATRIX_WIDTH}
          height={MATRIX_HEIGHT}
          fill="currentColor"
          className="start-page-shimmer pointer-events-none absolute top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2 text-foreground select-none"
          style={{ animationDuration: `${seconds}s`, animationDelay: `${-head}s` }}
        >
          {cells.map((cell) => (
            <rect
              key={`${cell.x}:${cell.y}`}
              x={cell.x}
              y={cell.y}
              width={MATRIX_CELL}
              height={MATRIX_CELL}
              rx={0.85}
              opacity={cell.opacity}
            />
          ))}
        </svg>
      ))}
      <OwcLogo className="relative h-7 w-auto text-foreground" />
    </div>
  );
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
