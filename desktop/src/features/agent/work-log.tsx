import { AlertTriangle, ArrowUpRight, Check, ChevronDown, ChevronRight, SquareTerminal, XCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type {
  AgentCrawlStatusItem,
  AgentCrawlWakeupItem,
  AgentSqlItem,
  AgentTimelineItem,
  AgentToolItem,
  AgentUserItem,
} from "@/features/agent/state";
import { count, formatNumber } from "@/lib/text";

export type WorkLogFoldGroup = {
  kind: "fold";
  id: string;
  items: (AgentSqlItem | AgentToolItem)[];
  sqlCount: number;
  hasUncertain: boolean;
  hasTruncated: boolean;
  durationMs: number | null;
};

export type CrawlRequestEntry = {
  kind: "crawl-request";
  crawls: AgentCrawlStatusItem[];
  approved: boolean;
};

export type TimelineRenderEntry =
  | { kind: "item"; item: AgentTimelineItem }
  | WorkLogFoldGroup
  | CrawlRequestEntry;

function patternsKey(crawls: readonly { pattern: string }[]): string {
  return JSON.stringify(crawls.map((crawl) => crawl.pattern));
}

function groupCrawlRequests(entries: readonly TimelineRenderEntry[]): TimelineRenderEntry[] {
  const approvals = new Set<string>();
  const started = new Set<string>();
  const grouped: TimelineRenderEntry[] = [];
  for (const entry of entries) {
    if (entry.kind === "item" && entry.item.kind === "crawl-approval" && entry.item.decision === "approved") {
      approvals.add(patternsKey(entry.item.crawls));
    }
    const item = entry.kind === "item" && entry.item.kind === "crawl-status" ? entry.item : null;
    const previous = grouped[grouped.length - 1];
    if (item && previous?.kind === "crawl-request" && previous.crawls[0].toolCallId === item.toolCallId) {
      previous.crawls.push(item);
    } else if (item) {
      grouped.push({ kind: "crawl-request", crawls: [item], approved: false });
    } else {
      grouped.push(entry);
    }
  }
  const requests = grouped.map((entry): TimelineRenderEntry => {
    if (entry.kind !== "crawl-request") return entry;
    if (entry.crawls.length === 1) return { kind: "item", item: entry.crawls[0] };
    const key = patternsKey(entry.crawls);
    started.add(key);
    return { ...entry, approved: approvals.has(key) };
  });
  return requests.filter(
    (entry) =>
      entry.kind !== "item" ||
      entry.item.kind !== "crawl-approval" ||
      entry.item.decision !== "approved" ||
      !started.has(patternsKey(entry.item.crawls)),
  );
}

export function formatDurationCompact(ms: number): string {
  const totalSeconds = Math.max(1, Math.round(ms / 1000));
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
}

export function formatLiveElapsed(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}m ${seconds}s`;
}

function isFoldableRoutineItem(item: AgentTimelineItem): item is AgentSqlItem | AgentToolItem {
  if (item.kind === "sql") return item.status === "done";
  if (item.kind === "tool") return item.status === "done";
  return false;
}

function turnDurationMs(turn: AgentUserItem | AgentCrawlWakeupItem | null): number | null {
  if (turn?.startedAt === undefined || turn.endedAt === null || turn.endedAt === undefined) return null;
  return Math.max(0, turn.endedAt - turn.startedAt);
}

export function buildTimelineEntries(items: readonly AgentTimelineItem[], busy: boolean): TimelineRenderEntry[] {
  type TurnSlice = {
    user: AgentUserItem | AgentCrawlWakeupItem | null;
    items: AgentTimelineItem[];
  };

  const turns: TurnSlice[] = [];
  let current: TurnSlice | null = null;

  for (const item of items) {
    if (item.kind === "user" || item.kind === "crawl-wakeup") {
      current = { user: item, items: [item] };
      turns.push(current);
    } else if (current) {
      current.items.push(item);
    } else {
      current = { user: null, items: [item] };
      turns.push(current);
    }
  }

  const entries: TimelineRenderEntry[] = [];

  for (let turnIndex = 0; turnIndex < turns.length; turnIndex += 1) {
    const turn = turns[turnIndex];
    const isLastTurn = turnIndex === turns.length - 1;
    const turnFinished =
      !isLastTurn ||
      !busy ||
      (turn.user !== null && turn.user.endedAt !== null && turn.user.endedAt !== undefined);

    const folds: WorkLogFoldGroup[] = [];
    let routineBuffer: (AgentSqlItem | AgentToolItem)[] = [];

    const flushRoutineBuffer = () => {
      if (routineBuffer.length < 2) {
        for (const item of routineBuffer) entries.push({ kind: "item", item });
        routineBuffer = [];
        return;
      }
      const sqlCount = routineBuffer.filter((entry) => entry.kind === "sql").length;
      const hasUncertain = routineBuffer.some((entry) => entry.kind === "sql" && Boolean(entry.indexingUncertain));
      const hasTruncated = routineBuffer.some(
        (entry) =>
          entry.kind === "sql" &&
          entry.returnedRows !== null &&
          entry.returnedRows !== undefined &&
          entry.totalRows !== null &&
          entry.totalRows !== undefined &&
          entry.returnedRows < entry.totalRows,
      );
      const fold: WorkLogFoldGroup = {
        kind: "fold",
        id: `fold-${routineBuffer[0].id}`,
        items: routineBuffer,
        sqlCount,
        hasUncertain,
        hasTruncated,
        durationMs: null,
      };
      folds.push(fold);
      entries.push(fold);
      routineBuffer = [];
    };

    for (const item of turn.items) {
      if (isFoldableRoutineItem(item)) {
        routineBuffer.push(item);
      } else {
        flushRoutineBuffer();
        entries.push({ kind: "item", item });
      }
    }
    flushRoutineBuffer();
    if (turnFinished && folds.length === 1) folds[0].durationMs = turnDurationMs(turn.user);
  }

  return groupCrawlRequests(entries);
}

export function findFoldGroupForItem(entries: readonly TimelineRenderEntry[], itemId: string): string | null {
  for (const entry of entries) {
    if (entry.kind === "fold" && entry.items.some((item) => item.id === itemId)) {
      return entry.id;
    }
  }
  return null;
}

export function SqlWorkRow({
  item,
  onOpenSql,
}: {
  item: AgentSqlItem;
  onOpenSql: (sql: string) => void;
}) {
  const [expanded, setExpanded] = useState(item.status === "error");
  const elapsedRef = useRef<HTMLSpanElement | null>(null);
  const fallbackStartRef = useRef<number | null>(null);
  if (item.status === "running" && fallbackStartRef.current === null) {
    fallbackStartRef.current = item.startedAt ?? Date.now();
  }
  const runningStartedAt = item.startedAt ?? fallbackStartRef.current;

  useEffect(() => {
    if (item.status !== "running" || runningStartedAt === null) return;
    const sync = () => {
      if (elapsedRef.current) {
        elapsedRef.current.textContent = formatLiveElapsed(Date.now() - runningStartedAt);
      }
    };
    sync();
    const interval = window.setInterval(sync, 1000);
    return () => window.clearInterval(interval);
  }, [item.status, runningStartedAt]);

  const statusText =
    item.status === "error"
      ? "Failed"
      : item.status === "cancelled"
        ? "Cancelled"
        : item.totalRows !== null && item.totalRows !== undefined
          ? item.returnedRows !== null && item.returnedRows !== undefined && item.returnedRows < item.totalRows
            ? `truncated · ${formatNumber(item.returnedRows)} of ${count(item.totalRows, "row")}`
            : count(item.totalRows, "row")
          : "Done";

  const preview = item.query.replace(/\s+/g, " ").trim();

  return (
    <div id={item.id} data-work-row="sql" className="min-h-6 text-xs">
      <div className="flex min-h-6 items-center gap-2 py-0.5">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={`SQL #${item.sqlNumber}`}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-muted-foreground transition-colors hover:text-foreground"
        >
          {item.status === "error" ? (
            <AlertTriangle className="size-3.5 shrink-0 text-destructive-foreground" aria-hidden="true" />
          ) : item.status === "cancelled" ? (
            <XCircle className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          ) : (
            <SquareTerminal className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          <span className="shrink-0 text-[11px] font-medium text-foreground tabular-nums">SQL #{item.sqlNumber}</span>
          <span aria-hidden="true" className="shrink-0 text-[11px] text-muted-foreground">·</span>
          {item.status === "running" ? (
            <span className="live-tool-shine shrink-0 text-[11px] tabular-nums">
              Running ·{" "}
              <span ref={elapsedRef}>
                {runningStartedAt !== null ? formatLiveElapsed(Date.now() - runningStartedAt) : "0s"}
              </span>
            </span>
          ) : (
            <span className="shrink-0 text-[11px] text-muted-foreground tabular-nums">{statusText}</span>
          )}
          {item.indexingUncertain && (
            <span className="inline-flex shrink-0 items-center gap-0.5 text-[11px] text-warning-foreground">
              <AlertTriangle className="size-3" aria-hidden="true" />
              Partial
            </span>
          )}
          {preview && (
            <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground/80">{preview}</span>
          )}
        </button>
        {item.query && (
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => onOpenSql(item.query)}
            className="h-5 shrink-0 gap-1 px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
          >
            SQL
            <ArrowUpRight className="size-3" />
          </Button>
        )}
      </div>

      {expanded && (
        <div className="mt-1 ml-5 space-y-1.5 border-l border-border/60 py-1 pl-3">
          {item.query && (
            <pre className="overflow-x-auto font-mono text-[11px] text-foreground select-text">{item.query}</pre>
          )}
          {item.coverage && (
            <p className={item.indexingUncertain ? "text-[11px] text-warning-foreground" : "text-[11px] text-muted-foreground"}>
              {item.coverage}
            </p>
          )}
          {item.error && (
            <p role="alert" className="font-mono text-[11px] text-destructive-foreground wrap-anywhere select-text">
              {item.error}
            </p>
          )}
        </div>
      )}
    </div>
  );
}

export function StatusWorkRow({ item }: { item: AgentToolItem }) {
  const [expanded, setExpanded] = useState(false);

  const icon =
    item.status === "error" ? (
      <AlertTriangle className="size-3.5 shrink-0 text-destructive-foreground" aria-hidden="true" />
    ) : item.status === "cancelled" ? (
      <XCircle className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
    ) : (
      <Check className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
    );

  return (
    <div id={item.id} data-work-row="tool" className="min-h-6 text-xs">
      <button
        type="button"
        aria-expanded={item.detail ? expanded : undefined}
        onClick={() => {
          if (item.detail) setExpanded((current) => !current);
        }}
        className="flex min-h-6 w-full items-center gap-1.5 py-0.5 text-left text-muted-foreground transition-colors hover:text-foreground"
      >
        {icon}
        <span className="min-w-0 flex-1 truncate">{item.summary}</span>
        {item.status === "cancelled" && <span className="shrink-0 text-[11px] text-muted-foreground">Cancelled</span>}
      </button>
      {expanded && item.detail && (
        <pre className="mt-1 ml-5 max-h-48 overflow-auto border-l border-border/60 py-1 pl-3 font-mono text-[11px] text-muted-foreground whitespace-pre-wrap select-text">
          {item.detail}
        </pre>
      )}
    </div>
  );
}

export function WorkLogFoldRow({
  group,
  expanded,
  onToggle,
  onOpenSql,
}: {
  group: WorkLogFoldGroup;
  expanded: boolean;
  onToggle: () => void;
  onOpenSql: (sql: string) => void;
}) {
  const otherSteps = group.items.length - group.sqlCount;
  const ran = [
    group.sqlCount > 0 ? count(group.sqlCount, "SQL query", "SQL queries") : null,
    otherSteps > 0 ? count(otherSteps, group.sqlCount > 0 ? "other step" : "step") : null,
  ]
    .filter((part) => part !== null)
    .join(" and ");
  const Icon = group.sqlCount > 0 ? SquareTerminal : Check;
  const Chevron = expanded ? ChevronDown : ChevronRight;

  return (
    <div data-work-fold={group.id} className="py-1 text-xs">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={onToggle}
        className="flex min-h-6 w-full items-center gap-1.5 text-left text-muted-foreground transition-colors hover:text-foreground"
      >
        <Icon className="size-3.5 shrink-0" aria-hidden="true" />
        <span className="tabular-nums">
          Ran {ran}
          {group.durationMs !== null && ` · Worked for ${formatDurationCompact(group.durationMs)}`}
        </span>
        <Chevron className="size-3.5 shrink-0" aria-hidden="true" />
        {group.hasUncertain && (
          <span className="ml-1 inline-flex items-center gap-0.5 text-[11px] text-warning-foreground">
            <AlertTriangle className="size-3" aria-hidden="true" />
            Partial coverage
          </span>
        )}
        {group.hasTruncated && (
          <span className="ml-1 inline-flex items-center gap-0.5 text-[11px] text-muted-foreground">
            · Truncated
          </span>
        )}
      </button>

      {expanded && (
        <div className="mt-1.5 max-h-72 space-y-1 overflow-auto border-l border-border/60 pl-3">
          {group.items.map((item) =>
            item.kind === "sql" ? (
              <SqlWorkRow key={item.id} item={item} onOpenSql={onOpenSql} />
            ) : (
              <StatusWorkRow key={item.id} item={item} />
            ),
          )}
        </div>
      )}
    </div>
  );
}

export function LiveActivityRow({
  items,
  statusMessage,
  startedAt,
  paused,
}: {
  items: readonly AgentTimelineItem[];
  statusMessage: string | null;
  startedAt: number | null;
  paused: boolean;
}) {
  const elapsedRef = useRef<HTMLSpanElement | null>(null);

  const latestItem = items.length > 0 ? items[items.length - 1] : null;
  const suppressedByVisibleRow =
    !paused &&
    !statusMessage &&
    latestItem !== null &&
    (latestItem.kind === "sql" || latestItem.kind === "tool") &&
    latestItem.status === "running";

  let runningSql: AgentSqlItem | null = null;
  let runningTool: AgentToolItem | null = null;
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === "user" || item.kind === "crawl-wakeup") break;
    if (item.kind === "sql" && item.status === "running" && !runningSql) {
      runningSql = item;
    } else if (item.kind === "tool" && item.status === "running" && !runningTool) {
      runningTool = item;
    }
  }

  let prefix: string;
  let showTimer = !suppressedByVisibleRow;

  if (paused) {
    const hasPendingView = items.some((item) => item.kind === "view-approval" && item.decision === "pending");
    const pendingCrawlApproval = items.find(
      (item) => item.kind === "crawl-approval" && item.decision === "pending",
    );
    const isRealCrawl =
      pendingCrawlApproval?.kind === "crawl-approval" &&
      (pendingCrawlApproval.toolName === "mcp__owc__crawl" || pendingCrawlApproval.toolName === "crawl");
    prefix =
      hasPendingView && !pendingCrawlApproval
        ? "Waiting for view approval"
        : pendingCrawlApproval && !isRealCrawl
          ? "Waiting for tool approval"
          : "Waiting for crawl approval";
    showTimer = false;
  } else if (statusMessage) {
    prefix = `${statusMessage.replace(/…$/, "")} · `;
  } else if (runningSql) {
    prefix = `Running SQL #${runningSql.sqlNumber} · `;
  } else if (runningTool) {
    prefix = `${runningTool.summary.replace(/…$/, "")} · `;
  } else {
    prefix = "Working for ";
  }

  useEffect(() => {
    if (!showTimer || startedAt === null) return;
    const sync = () => {
      if (elapsedRef.current) {
        elapsedRef.current.textContent = formatLiveElapsed(Date.now() - startedAt);
      }
    };
    sync();
    const interval = window.setInterval(sync, 1000);
    return () => window.clearInterval(interval);
  }, [showTimer, startedAt]);

  if (suppressedByVisibleRow) {
    return null;
  }

  return (
    <div role="status" data-live-activity="true" className="flex min-h-6 items-center py-0.5 text-xs">
      <span className={paused ? "text-muted-foreground" : "live-tool-shine"}>
        {prefix}
        {showTimer && (
          <span ref={elapsedRef} className="tabular-nums">
            {startedAt !== null ? formatLiveElapsed(Date.now() - startedAt) : "0s"}
          </span>
        )}
      </span>
    </div>
  );
}
