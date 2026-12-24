import { cn } from "cn";
import { count, formatNumber } from "@/lib/text";
import { litTiles } from "@/lib/tiles";

export type CrawlTileMeterProps = {
  indexed: number;
  awaiting: number;
  captured: number;
  places?: number;
  limit: number | null;
  active: boolean;
  tiles?: number;
  size?: "sm" | "md";
  className?: string;
};

const AWAITING_PULSE = [
  { delay: -0.25, duration: 2.3 },
  { delay: -1.05, duration: 2.7 },
  { delay: -1.65, duration: 2.5 },
  { delay: -0.65, duration: 2.1 },
];

const PEER_PULSE = [
  { delay: -0.35, duration: 2.5 },
  { delay: -1.25, duration: 2.9 },
  { delay: -0.8, duration: 2.4 },
  { delay: -1.7, duration: 2.7 },
  { delay: -0.15, duration: 2.6 },
  { delay: -1.45, duration: 2.3 },
  { delay: -0.95, duration: 2.8 },
];

function computeCrawlTiles(
  indexed: number,
  awaiting: number,
  captured: number,
  places: number | undefined,
  limit: number | null,
  active: boolean,
  totalTiles: number,
): { indexedTiles: number; awaitingTiles: number; remainingTiles: number } {
  const counted = Math.max(captured, indexed + awaiting);
  const share = limit !== null && places !== undefined && counted > 0 ? places / counted : 1;
  const ready = Math.max(0, indexed) * share;
  const pending = Math.max(0, awaiting) * share;
  const seen = counted * share;

  let denominator: number;
  if (limit !== null && limit > 0) {
    denominator = Math.max(limit, seen, 1);
  } else if (!active) {
    denominator = Math.max(seen, 1);
  } else {
    denominator = Math.max(Math.ceil(seen / 0.72), seen + 1, 1);
  }

  const hasRemaining = limit !== null ? seen < limit : active;
  const maxFilled = hasRemaining && totalTiles >= 4 ? totalTiles - 1 : totalTiles;

  let indexedTiles = ready > 0 ? Math.max(1, Math.round((ready / denominator) * totalTiles)) : 0;
  let awaitingTiles = pending > 0 ? Math.max(1, Math.ceil((pending / denominator) * totalTiles)) : 0;

  if (pending > 0 && indexedTiles + awaitingTiles > maxFilled) {
    const reserveForAwaiting = Math.min(awaitingTiles, Math.max(1, maxFilled - (ready > 0 ? 1 : 0)));
    awaitingTiles = reserveForAwaiting;
    indexedTiles = Math.max(ready > 0 ? 1 : 0, Math.min(indexedTiles, maxFilled - awaitingTiles));
  } else if (indexedTiles > maxFilled) {
    indexedTiles = maxFilled;
  }

  const remainingTiles = Math.max(0, totalTiles - indexedTiles - awaitingTiles);
  return { indexedTiles, awaitingTiles, remainingTiles };
}

export function CrawlTileMeter({
  indexed,
  awaiting,
  captured,
  places,
  limit,
  active,
  tiles,
  size = "md",
  className,
}: CrawlTileMeterProps) {
  const totalTiles = tiles ?? (size === "sm" ? 16 : 50);
  const { indexedTiles, awaitingTiles } = computeCrawlTiles(indexed, awaiting, captured, places, limit, active, totalTiles);
  const cellClass = size === "sm" ? "size-[5px] rounded-[1px]" : "size-[7px] rounded-[1.5px]";
  const gapClass = size === "sm" ? "gap-[2px]" : "gap-[3px]";

  return (
    <span
      aria-hidden="true"
      data-crawl-tile-meter="true"
      className={cn("inline-flex shrink-0 items-center", gapClass, className)}
    >
      {Array.from({ length: totalTiles }, (_, index) => {
        if (index < indexedTiles) {
          return <span key={index} className={cn(cellClass, "bg-foreground/90")} />;
        }
        if (index < indexedTiles + awaitingTiles) {
          const pulse = AWAITING_PULSE[(index - indexedTiles) % AWAITING_PULSE.length];
          return (
            <span key={index} className={cn("relative overflow-hidden bg-foreground/34", cellClass)}>
              <span
                className="absolute inset-0 bg-foreground/95 animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-50"
                style={{ ["--cell-duration" as string]: `${pulse.duration}s`, animationDelay: `${pulse.delay}s` }}
              />
            </span>
          );
        }
        return <span key={index} className={cn(cellClass, "bg-foreground/[0.08]")} />;
      })}
    </span>
  );
}

export function CrawlTileSwatch({
  kind,
  pulsing = false,
}: {
  kind: "indexed" | "awaiting" | "remaining";
  pulsing?: boolean;
}) {
  if (kind === "indexed") {
    return <span aria-hidden="true" className="inline-block size-[6px] shrink-0 rounded-[1px] bg-foreground/90" />;
  }
  if (kind === "remaining") {
    return <span aria-hidden="true" className="inline-block size-[6px] shrink-0 rounded-[1px] bg-foreground/[0.14]" />;
  }
  return (
    <span aria-hidden="true" className="relative inline-block size-[6px] shrink-0 overflow-hidden rounded-[1px] bg-foreground/34">
      {pulsing && (
        <span
          className="absolute inset-0 bg-foreground/95 animate-[owc-cell_2.4s_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-50"
          style={{ animationDelay: "-0.6s" }}
        />
      )}
    </span>
  );
}

export function TileBar({ share }: { share: number }) {
  const lit = litTiles(share, 0.05, 20);
  return (
    <span aria-hidden="true" data-tile-bar={lit} className="inline-flex shrink-0 gap-[2px]">
      {Array.from({ length: 20 }, (_, index) => (
        <span key={index} className={cn("size-[5px] rounded-[1px]", index < lit ? "bg-foreground/90" : "bg-foreground/[0.08]")} />
      ))}
    </span>
  );
}

export type CoverageMetrics = {
  answeredPeers: number | null;
  expectedPeers: number | null;
  readyCaptures: number | null;
  archivedCaptures: number | null;
  awaitingCaptures: number;
  missingSites: string[];
  uncertain: boolean;
  detail: string;
};

function parseFormattedInteger(raw: string): number {
  return Number(raw.replaceAll(",", ""));
}

export function parseCoverageMetrics(rawCoverage: string, indexingUncertain: boolean): CoverageMetrics {
  const raw = rawCoverage.trim();
  const peersMatch = /(\d[\d,]*)\s*(?:of|\/)\s*(\d[\d,]*)\s+(?:peers|indexers|expected\s+replies)\s+answered/i.exec(raw);
  const capturesMatch = /(?:Coverage:\s*)?(\d[\d,]*)\s+(?:ready\s+)?of\s+(\d[\d,]*)\s+archived\s+captures?/i.exec(raw);
  const awaitingMatch = /(\d[\d,]*)\s+(?:captures?\s+)?awaiting\s+indexing/i.exec(raw);
  const missingMatch = /Missing\s+sites:\s*(.+?)(?:\.\s|\.$|\s*·|$)/i.exec(raw);

  const answeredPeers = peersMatch ? parseFormattedInteger(peersMatch[1]) : null;
  const expectedPeers = peersMatch ? parseFormattedInteger(peersMatch[2]) : null;
  const readyCaptures = capturesMatch ? parseFormattedInteger(capturesMatch[1]) : null;
  const archivedCaptures = capturesMatch ? parseFormattedInteger(capturesMatch[2]) : null;
  const derivedAwaiting =
    readyCaptures !== null && archivedCaptures !== null ? Math.max(0, archivedCaptures - readyCaptures) : 0;
  const awaitingCaptures = awaitingMatch ? Math.max(parseFormattedInteger(awaitingMatch[1]), derivedAwaiting) : derivedAwaiting;
  const missingSites = missingMatch
    ? missingMatch[1]
        .split(",")
        .map((site) => site.trim())
        .filter(Boolean)
    : [];

  const uncertain = Boolean(
    indexingUncertain ||
      (expectedPeers !== null && expectedPeers > 0 && answeredPeers !== null && answeredPeers < expectedPeers) ||
      (archivedCaptures !== null && readyCaptures !== null && readyCaptures < archivedCaptures) ||
      awaitingCaptures > 0 ||
      missingSites.length > 0,
  );

  return {
    answeredPeers,
    expectedPeers,
    readyCaptures,
    archivedCaptures,
    awaitingCaptures,
    missingSites,
    uncertain,
    detail: raw,
  };
}

function computeCoverageTiles(
  metrics: CoverageMetrics,
  totalTiles: number,
): { solidTiles: number; pulsingTiles: number; emptyTiles: number } {
  const hasMissingPeers =
    (metrics.expectedPeers !== null &&
      metrics.expectedPeers > 0 &&
      metrics.answeredPeers !== null &&
      metrics.answeredPeers < metrics.expectedPeers) ||
    metrics.missingSites.length > 0;
  const hasIndexingGap =
    metrics.awaitingCaptures > 0 ||
    (metrics.archivedCaptures !== null &&
      metrics.readyCaptures !== null &&
      metrics.readyCaptures < metrics.archivedCaptures);

  if (metrics.archivedCaptures !== null && metrics.archivedCaptures > 0 && metrics.readyCaptures !== null) {
    const captureRatio = Math.min(1, Math.max(0, metrics.readyCaptures / metrics.archivedCaptures));
    const peerRatio =
      metrics.expectedPeers !== null && metrics.expectedPeers > 0 && metrics.answeredPeers !== null
        ? Math.min(1, Math.max(0, metrics.answeredPeers / metrics.expectedPeers))
        : 1;
    const effectiveRatio = Math.min(captureRatio, peerRatio);

    let solidTiles = metrics.readyCaptures > 0 ? Math.max(1, Math.round(effectiveRatio * totalTiles)) : 0;
    const reservedMissing = hasMissingPeers ? 1 : 0;
    const reservedIndexing = hasIndexingGap ? 1 : 0;
    solidTiles = Math.min(solidTiles, Math.max(0, totalTiles - reservedMissing - reservedIndexing));

    let pulsingTiles = 0;
    if (hasIndexingGap) {
      const gapRatio = metrics.awaitingCaptures / Math.max(metrics.archivedCaptures, 1);
      pulsingTiles = Math.max(1, Math.min(totalTiles - solidTiles - reservedMissing, Math.ceil(gapRatio * totalTiles)));
    }
    const emptyTiles = Math.max(0, totalTiles - solidTiles - pulsingTiles);
    return { solidTiles, pulsingTiles, emptyTiles };
  }

  if (metrics.expectedPeers !== null && metrics.expectedPeers > 0 && metrics.answeredPeers !== null) {
    const peerRatio = Math.min(1, Math.max(0, metrics.answeredPeers / metrics.expectedPeers));
    let solidTiles = metrics.answeredPeers > 0 ? Math.max(1, Math.round(peerRatio * totalTiles)) : 0;
    if (hasMissingPeers) {
      solidTiles = Math.min(solidTiles, totalTiles - 1);
    }
    const pulsingTiles = hasIndexingGap ? Math.min(1, totalTiles - solidTiles) : 0;
    const emptyTiles = Math.max(0, totalTiles - solidTiles - pulsingTiles);
    return { solidTiles, pulsingTiles, emptyTiles };
  }

  if (metrics.uncertain) {
    const pulsingTiles = Math.min(2, totalTiles);
    const solidTiles = Math.max(0, Math.round(totalTiles * 0.6));
    return { solidTiles, pulsingTiles, emptyTiles: Math.max(0, totalTiles - solidTiles - pulsingTiles) };
  }

  return { solidTiles: totalTiles, pulsingTiles: 0, emptyTiles: 0 };
}

export function CoverageStamp({
  metrics,
  tiles = 10,
  className,
}: {
  metrics: CoverageMetrics;
  tiles?: number;
  className?: string;
}) {
  const { solidTiles, pulsingTiles } = computeCoverageTiles(metrics, tiles);
  const hasMissingPeers =
    (metrics.expectedPeers !== null &&
      metrics.expectedPeers > 0 &&
      metrics.answeredPeers !== null &&
      metrics.answeredPeers < metrics.expectedPeers) ||
    metrics.missingSites.length > 0;
  const hasIndexingGap =
    metrics.awaitingCaptures > 0 ||
    (metrics.archivedCaptures !== null &&
      metrics.readyCaptures !== null &&
      metrics.readyCaptures < metrics.archivedCaptures);
  const warningTone = hasMissingPeers || (metrics.uncertain && !hasIndexingGap);

  const capturesLabel =
    metrics.readyCaptures !== null && metrics.archivedCaptures !== null && metrics.archivedCaptures > 0
      ? `${formatNumber(metrics.readyCaptures)}/${formatNumber(metrics.archivedCaptures)}`
      : null;
  const peersLabel =
    metrics.answeredPeers !== null && metrics.expectedPeers !== null && metrics.expectedPeers > 0
      ? `${formatNumber(metrics.answeredPeers)}/${formatNumber(metrics.expectedPeers)} peers`
      : null;
  const missingLabel =
    metrics.missingSites.length > 0
      ? `missing ${metrics.missingSites.length === 1 ? metrics.missingSites[0] : count(metrics.missingSites.length, "site")}`
      : null;
  const fallbackLabel = !capturesLabel && !peersLabel ? metrics.detail || "Local index" : null;

  const tooltip =
    metrics.detail ||
    [
      capturesLabel ? `${capturesLabel} archived captures` : null,
      peersLabel ? `${peersLabel} answered` : null,
      metrics.awaitingCaptures > 0 ? `${count(metrics.awaitingCaptures, "capture")} awaiting indexing` : null,
      missingLabel,
    ]
      .filter(Boolean)
      .join(" · ");

  return (
    <span
      data-coverage-stamp="true"
      title={tooltip}
      className={cn(
        "inline-flex max-w-full items-center gap-2 rounded-md border px-2 py-0.5 text-[11px] tabular-nums",
        warningTone
          ? "border-warning/35 bg-warning/10 text-warning-foreground"
          : hasIndexingGap
            ? "border-border bg-muted/70 text-muted-foreground"
            : "border-border/80 bg-background/50 text-muted-foreground",
        className,
      )}
    >
      <span aria-hidden="true" className="inline-flex shrink-0 items-center gap-[2px]">
        {Array.from({ length: tiles }, (_, index) => {
          if (index < solidTiles) {
            return (
              <span
                key={index}
                className={cn(
                  "size-[5px] rounded-[1px]",
                  warningTone ? "bg-warning/85" : hasIndexingGap ? "bg-foreground/80" : "bg-foreground/70",
                )}
              />
            );
          }
          if (index < solidTiles + pulsingTiles) {
            const pulse = AWAITING_PULSE[(index - solidTiles) % AWAITING_PULSE.length];
            return (
              <span
                key={index}
                className="relative size-[5px] overflow-hidden rounded-[1px] bg-warning/25"
              >
                <span
                  className="absolute inset-0 bg-warning animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-60"
                  style={{ ["--cell-duration" as string]: `${pulse.duration}s`, animationDelay: `${pulse.delay}s` }}
                />
              </span>
            );
          }
          return (
            <span
              key={index}
              className={cn(
                "size-[5px] rounded-[1px]",
                warningTone ? "bg-warning/20" : "bg-foreground/[0.09]",
              )}
            />
          );
        })}
      </span>

      <span className="type-telemetry flex min-w-0 items-center gap-1.5 text-[10.5px] leading-none">
        {warningTone && (
          <>
            <span className="font-sans font-medium tracking-normal text-warning-foreground">Partial</span>
            <span aria-hidden="true" className="text-warning-foreground/70">
              ·
            </span>
          </>
        )}
        {capturesLabel && (
          <span className={cn("font-medium", warningTone ? "text-warning-foreground" : "text-foreground/90")}>
            {capturesLabel}
          </span>
        )}
        {capturesLabel && peersLabel && (
          <span aria-hidden="true" className={warningTone ? "text-warning-foreground/70" : "text-muted-foreground/75"}>
            ·
          </span>
        )}
        {peersLabel && <span className={warningTone ? "text-warning-foreground/90" : "text-muted-foreground"}>{peersLabel}</span>}
        {missingLabel && (
          <>
            <span aria-hidden="true" className="text-warning-foreground/70">
              ·
            </span>
            <span className="truncate text-warning-foreground">{missingLabel}</span>
          </>
        )}
        {fallbackLabel && <span className="truncate font-sans tracking-normal">{fallbackLabel}</span>}
      </span>
    </span>
  );
}

export function PeerClusterTiles({
  state,
  boardPeers,
  activeCrawls,
  className,
}: {
  state: "running" | "pending" | "info" | "warning" | "error" | "idle";
  boardPeers: number;
  activeCrawls: number;
  className?: string;
}) {
  const columns = state === "running" ? (boardPeers >= 7 ? 4 : boardPeers >= 5 ? 3 : 2) : 2;
  const totalSlots = columns * 2;
  const litPeers = state === "running" ? Math.max(1, Math.min(boardPeers, totalSlots)) : 0;
  const crawling = state === "running" && activeCrawls > 0;

  return (
    <span
      aria-hidden="true"
      data-peer-cluster="true"
      className={cn("inline-grid shrink-0 grid-flow-col grid-rows-2 gap-[2px]", className)}
    >
      {Array.from({ length: totalSlots }, (_, index) => {
        if (state === "pending") {
          const pulse = PEER_PULSE[index % PEER_PULSE.length];
          return (
            <span
              key={index}
              className="size-[5px] rounded-[1px] bg-foreground animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-35"
              style={{ ["--cell-duration" as string]: `${pulse.duration}s`, animationDelay: `${pulse.delay}s` }}
            />
          );
        }

        if (state === "info") {
          const pulse = PEER_PULSE[index % PEER_PULSE.length];
          return (
            <span
              key={index}
              className={cn(
                "size-[5px] rounded-[1px]",
                index === 0
                  ? "bg-info"
                  : "bg-info/60 animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-35",
              )}
              style={
                index === 0
                  ? undefined
                  : { ["--cell-duration" as string]: `${pulse.duration}s`, animationDelay: `${pulse.delay}s` }
              }
            />
          );
        }

        if (state === "warning") {
          return (
            <span
              key={index}
              className={cn("size-[5px] rounded-[1px]", index === 0 ? "bg-warning" : "bg-warning/25")}
            />
          );
        }

        if (state === "error") {
          return (
            <span
              key={index}
              className={cn("size-[5px] rounded-[1px]", index === 0 ? "bg-destructive" : "bg-destructive/20")}
            />
          );
        }

        if (state === "idle") {
          return <span key={index} className="size-[5px] rounded-[1px] bg-foreground/15" />;
        }

        if (index === 0) {
          return <span key={index} className="size-[5px] rounded-[1px] bg-success" />;
        }

        if (index < litPeers) {
          if (crawling) {
            const pulse = PEER_PULSE[(index - 1) % PEER_PULSE.length];
            return (
              <span key={index} className="relative size-[5px] overflow-hidden rounded-[1px] bg-foreground/30">
                <span
                  className="absolute inset-0 bg-foreground/85 animate-[owc-cell_var(--cell-duration)_ease-in-out_infinite_backwards] motion-reduce:animate-none motion-reduce:opacity-50"
                  style={{ ["--cell-duration" as string]: `${pulse.duration}s`, animationDelay: `${pulse.delay}s` }}
                />
              </span>
            );
          }
          return <span key={index} className="size-[5px] rounded-[1px] bg-foreground/60" />;
        }

        return <span key={index} className="size-[5px] rounded-[1px] bg-foreground/[0.11]" />;
      })}
    </span>
  );
}
