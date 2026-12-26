import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Compass,
  Globe,
  Layers,
  Pencil,
  Plus,
  RefreshCw,
  ShieldAlert,
  Square,
  SquareTerminal,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useResearch } from "@/app/research";
import { type Research, hasCustomSql, researchElementId } from "@/app/research-state";
import { AgentIcon } from "@/components/icons/agent-icon";
import { LoadingTiles } from "@/components/loading-progress";
import {
  buildAgentCorpusChips,
  useStartPageCorpus,
} from "@/components/start-page-corpus";
import { StateDot } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { agentBridge, type HarnessInfo } from "@/features/agent/bridge";
import { CrawlApprovalCard, CrawlStatusCard } from "@/features/agent/crawl-card";
import { CrawlRequestCard } from "@/features/agent/crawl-request";
import { HarnessIcon, HarnessPicker } from "@/features/agent/harness-picker";
import { AssistantMarkdown } from "@/features/agent/markdown";
import { OutputsIsland } from "@/features/agent/outputs-island";
import {
  type AgentContextChip,
  type AgentCrawlApprovalItem,
  type AgentTab,
  type AgentViewApprovalItem,
  buildBrowseContextChip,
  buildSqlContextChip,
  collectOutputs,
  hasPendingApproval,
  chooseHarness,
  loadModel,
} from "@/features/agent/state";
import { useTimelineFollow } from "@/features/agent/use-timeline-follow";
import { ViewApprovalCard } from "@/features/agent/view-approval-card";
import { VisualCard } from "@/features/agent/visual-card";
import {
  LiveActivityRow,
  SqlWorkRow,
  StatusWorkRow,
  WorkLogFoldRow,
  buildTimelineEntries,
  findFoldGroupForItem,
} from "@/features/agent/work-log";
import { useViews } from "@/features/views/queries";
import { buildViewAgentContext } from "@/features/views/view-helpers";
import type { ViewInfo } from "@/lib/control";
import { count } from "@/lib/text";

const PAGE_CONTEXT_STARTERS = [
  "Summarise this page",
  "What changed since the previous capture?",
  "Find similar pages",
] as const;

const STARTER_PROMPTS = [
  "Summarise the corpus",
  "Chart captured pages by site",
  "Check crawl status and indexing progress",
] as const;

function bannerErrorDetails(error: { message: string; raw?: string } | null): string | null {
  if (!error?.raw) return null;
  const lines = error.raw.split(/\r?\n/);
  if (lines.length > 1 && lines[0].trim() === error.message.trim()) {
    const rest = lines.slice(1).join("\n").trim();
    return rest.length > 0 ? rest : null;
  }
  return error.raw;
}

const COMPOSER_MIN_HEIGHT_PX = 44;
const COMPOSER_MAX_HEIGHT_PX = 208;

function keyboardFocusIsOnChrome(researchId: string): boolean {
  const focused = document.activeElement;
  if (!focused) return false;
  if (focused.id === researchElementId(researchId) && focused.matches(":focus-visible")) return true;
  return Boolean(focused.closest('header [role="tablist"], aside[aria-label="Researches and navigation"]'));
}

function hasOpenOverlay(): boolean {
  return Boolean(
    document.querySelector('[role="menu"], [role="dialog"], [data-state="open"][data-slot="dropdown-menu-content"]'),
  );
}

function syncTextareaHeight(el: HTMLTextAreaElement | null, minPx: number, maxPx: number) {
  if (!el) return;
  el.style.height = "auto";
  const scrollHeight = el.scrollHeight;
  if (scrollHeight > 0) {
    const next = Math.min(maxPx, Math.max(minPx, scrollHeight));
    el.style.height = `${next}px`;
    el.style.overflowY = scrollHeight > maxPx ? "auto" : "hidden";
  }
}

type MentionMatch = {
  start: number;
  end: number;
  query: string;
};

export function findMentionMatch(value: string, cursor: number): MentionMatch | null {
  const pos = Math.max(0, Math.min(cursor, value.length));
  let start = pos;
  while (start > 0 && !/\s/.test(value[start - 1])) {
    start -= 1;
  }
  const token = value.slice(start, pos);
  if (!token.startsWith("@")) return null;
  if (start > 0 && !/\s/.test(value[start - 1])) return null;
  return {
    start,
    end: pos,
    query: token.slice(1),
  };
}

function matchesContextQuery(chip: AgentContextChip, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  if (chip.label.toLowerCase().includes(q)) return true;
  if (chip.kind === "browse") {
    return chip.url.toLowerCase().includes(q) || chip.site.toLowerCase().includes(q);
  }
  if (chip.kind === "view") {
    return (
      chip.name.toLowerCase().includes(q) ||
      chip.sql.toLowerCase().includes(q) ||
      Boolean(chip.description?.toLowerCase().includes(q))
    );
  }
  return chip.sql.toLowerCase().includes(q);
}

function replaceMentionToken(
  value: string,
  match: MentionMatch,
  replacement: string,
): { text: string; caret: number } {
  const before = value.slice(0, match.start);
  const after = value.slice(match.end);
  if (replacement) {
    const space = /^\s/.test(after) ? "" : " ";
    return {
      text: `${before}${replacement}${space}${after}`,
      caret: before.length + replacement.length + 1,
    };
  }
  if (before.endsWith(" ") && after.startsWith(" ")) {
    return { text: `${before}${after.slice(1)}`, caret: before.length };
  }
  return { text: `${before}${after}`, caret: before.length };
}

function buildContextChoices(
  researches: readonly Research[],
  currentResearchId: string,
  views: readonly ViewInfo[],
  attached: readonly AgentContextChip[],
): AgentContextChip[] {
  const attachedIds = new Set(attached.map((chip) => chip.id));
  const choices: AgentContextChip[] = [];
  const ordered = [
    ...researches.filter((item) => item.id === currentResearchId),
    ...researches.filter((item) => item.id !== currentResearchId),
  ];

  for (const item of ordered) {
    if (item.browse.view.kind === "page") {
      const chip = buildBrowseContextChip({
        url: item.browse.view.hit.url,
        site: item.browse.view.hit.site,
        title: item.browse.view.hit.title,
        observedAt: item.browse.view.hit.observedAt,
      });
      if (!attachedIds.has(chip.id)) {
        attachedIds.add(chip.id);
        choices.push(chip);
      }
    }
    if (hasCustomSql(item.sql) && item.sql.sql.trim().length > 0) {
      const summary =
        item.sql.run.status === "done"
          ? `${count(item.sql.run.result.rows.length, "row")} · ${item.sql.run.result.coverage}`
          : null;
      const error = item.sql.run.status === "failed" ? item.sql.run.message : null;
      const chip = buildSqlContextChip({
        sql: item.sql.sql,
        summary,
        error,
        idSuffix: item.id,
      });
      if (!attachedIds.has(chip.id)) {
        attachedIds.add(chip.id);
        choices.push(chip);
      }
    }
  }

  for (const view of views) {
    const chip = buildViewAgentContext(view);
    if (!attachedIds.has(chip.id)) choices.push(chip);
  }

  return choices;
}

function NoHarnessCard({
  harnesses,
  error,
  busy,
  onRescan,
  onOpenBrowse,
}: {
  harnesses: readonly HarnessInfo[];
  error: string | null;
  busy: boolean;
  onRescan: () => void;
  onOpenBrowse?: () => void;
}) {
  const docsLinks: Record<string, string> = {
    claude: "https://docs.anthropic.com/en/docs/claude-code",
    codex: "https://github.com/openai/codex",
    antigravity: "https://antigravity.google",
    pi: "https://pi.dev",
  };
  return (
    <section
      aria-label="AI harness setup"
      className="w-full max-w-xl rounded-lg border bg-card p-5 text-left text-xs shadow-xs"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="space-y-1">
          <h2 className="text-sm font-semibold text-foreground">Connect a local AI assistant</h2>
          <p className="leading-relaxed text-muted-foreground">
            Agent works with an AI assistant installed on this computer using your own account.
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {onOpenBrowse && (
            <Button type="button" size="xs" variant="ghost" onClick={onOpenBrowse}>
              <Compass />
              Browse
            </Button>
          )}
          <Button type="button" size="xs" variant="outline" disabled={busy} onClick={onRescan}>
            <RefreshCw className={busy ? "animate-spin" : undefined} />
            Rescan
          </Button>
        </div>
      </div>

      {error && (
        <p role="alert" className="mt-3 font-mono text-[11px] text-destructive-foreground wrap-anywhere">
          {error}
        </p>
      )}

      {harnesses.length > 0 ? (
        <ul className="mt-3 divide-y rounded-md border bg-panel">
          {harnesses.map((harness) => (
            <li key={harness.id} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
              <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                <HarnessIcon harness={harness} className="size-3.5 shrink-0 text-muted-foreground" />
                <span>{harness.displayName}</span>
              </span>
              <span className="flex items-center gap-2 text-muted-foreground">
                <span>{harness.detail.replace(/`/g, "")}</span>
                {docsLinks[harness.id] && (
                  <a
                    href={docsLinks[harness.id]}
                    target="_blank"
                    rel="noreferrer"
                    className="font-medium text-foreground underline underline-offset-2 hover:text-primary"
                  >
                    Install
                  </a>
                )}
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="mt-3 rounded-md border bg-panel p-3 text-muted-foreground">
          Install Claude Code, Codex, Antigravity or Pi and sign in, then click Rescan.
        </p>
      )}
    </section>
  );
}

const CONTEXT_ICONS = { browse: Globe, sql: SquareTerminal, view: Layers } as const;

function ContextIcon({ kind, className }: { kind: AgentContextChip["kind"]; className?: string }) {
  const Icon = CONTEXT_ICONS[kind];
  return <Icon className={className} aria-hidden="true" />;
}

function ContextChipPill({
  chip,
  onRemove,
}: {
  chip: AgentContextChip;
  onRemove?: () => void;
}) {
  return (
    <span className="inline-flex max-w-64 items-center gap-1.5 rounded-full border bg-panel px-2.5 py-0.5 text-[11px] text-foreground">
      <ContextIcon kind={chip.kind} className="size-3 shrink-0 text-muted-foreground" />
      <span className="truncate" title={chip.kind === "browse" ? chip.url : chip.sql}>
        {chip.label}
      </span>
      {onRemove && (
        <button
          type="button"
          aria-label={`Remove context ${chip.label}`}
          title={`Remove ${chip.label}`}
          onClick={onRemove}
          className="ml-0.5 rounded-full p-0.5 text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
        >
          <X className="size-3" />
        </button>
      )}
    </span>
  );
}

export function AgentScreen({
  researchId,
  tab,
  active,
}: {
  researchId?: string;
  tab: AgentTab;
  active: boolean;
}) {
  const {
    scope,
    researches,
    openBrowse,
    openSql,
    openOperational,
    setResearchView,
    setAgentDraft,
    setAgentHarness,
    setAgentModel,
    addAgentContext,
    removeAgentContext,
    sendAgentPrompt,
    enqueueAgentPrompt,
    removeQueuedPrompt,
    editQueuedPrompt,
    dismissAgentBannerError,
    cancelAgentTurn,
    respondAgentPermission,
    updateAgentVisualSummary,
    toggleAgentCrawlWatch,
  } = useResearch();

  const currentId = researchId ?? tab.id;
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);

  const [expandedFolds, setExpandedFolds] = useState<Set<string>>(() => new Set());
  const [pendingJumpItemId, setPendingJumpItemId] = useState<string | null>(null);
  const [errorDetailsOpen, setErrorDetailsOpen] = useState(false);
  const [offscreenApprovalId, setOffscreenApprovalId] = useState<string | null>(null);
  const [mentionCursor, setMentionCursor] = useState<number>(0);
  const [mentionDismissedAt, setMentionDismissedAt] = useState<number | null>(null);
  const [mentionActiveIndex, setMentionActiveIndex] = useState<number>(0);

  const queryClient = useQueryClient();
  const refreshHarnessesRef = useRef(false);
  const harnessesQuery = useQuery({
    queryKey: ["agent", "harnesses"],
    queryFn: () => {
      const refresh = refreshHarnessesRef.current;
      refreshHarnessesRef.current = false;
      return agentBridge.harnesses(refresh);
    },
    networkMode: "always",
    staleTime: 30_000,
    retry: false,
  });

  const rescanHarnesses = useCallback(() => {
    refreshHarnessesRef.current = true;
    queryClient.removeQueries({ queryKey: ["agent", "models"] });
    void harnessesQuery.refetch();
  }, [harnessesQuery, queryClient]);

  const harnesses = harnessesQuery.data ?? [];
  const availableHarnesses = useMemo(() => harnesses.filter((item) => item.available), [harnesses]);
  const selectedHarness = useMemo(
    () => chooseHarness(harnesses, tab.harnessId),
    [harnesses, tab.harnessId],
  );
  const noHarnessAvailable = !harnessesQuery.isPending && availableHarnesses.length === 0;

  useEffect(() => {
    if (!active || tab.sessionId !== null) return;
    const onFocus = () => {
      if (noHarnessAvailable) {
        rescanHarnesses();
      } else {
        void harnessesQuery.refetch();
      }
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [active, tab.sessionId, noHarnessAvailable, rescanHarnesses, harnessesQuery]);

  const corpus = useStartPageCorpus(scope, active && tab.items.length === 0 && tab.contexts.length === 0);
  const liveChips = buildAgentCorpusChips(corpus);
  const busy = tab.sessionStatus === "starting" || tab.sessionStatus === "streaming";
  const pendingApproval = useMemo(() => hasPendingApproval(tab), [tab]);
  const outputs = useMemo(() => collectOutputs(tab.items), [tab.items]);
  const hasOutputs = outputs.crawls.length + outputs.visuals.length + outputs.sqls.length > 0;
  const timelineEntries = useMemo(() => buildTimelineEntries(tab.items, busy), [tab.items, busy]);
  const views = useViews(active ? scope : null).data;
  const contextChoices = useMemo(
    () => buildContextChoices(researches, currentId, views ?? [], tab.contexts),
    [researches, currentId, views, tab.contexts],
  );

  const latestTurnInfo = useMemo(() => {
    let lastUserIndex = -1;
    for (let i = tab.items.length - 1; i >= 0; i -= 1) {
      if (tab.items[i].kind === "user" || tab.items[i].kind === "crawl-wakeup") {
        lastUserIndex = i;
        break;
      }
    }
    if (lastUserIndex < 0) {
      return { latestUserId: null, hasExpandedWork: false };
    }
    let hasExpandedWork = false;
    for (let i = lastUserIndex + 1; i < tab.items.length; i += 1) {
      const kind = tab.items[i].kind;
      if (
        kind === "sql" ||
        kind === "tool" ||
        kind === "visual" ||
        kind === "crawl-approval" ||
        kind === "view-approval" ||
        kind === "crawl-status"
      ) {
        hasExpandedWork = true;
        break;
      }
    }
    return { latestUserId: tab.items[lastUserIndex].id, hasExpandedWork };
  }, [tab.items]);

  const timelineFollow = useTimelineFollow({
    tabId: currentId,
    active,
    scrollRef,
    contentRef,
    turnExpandedPastAnchor: latestTurnInfo.hasExpandedWork,
    itemCount: tab.items.length,
  });

  const lastObservedUserIdRef = useRef<string | null>(latestTurnInfo.latestUserId);

  useEffect(() => {
    const nextUserId = latestTurnInfo.latestUserId;
    if (nextUserId && nextUserId !== lastObservedUserIdRef.current) {
      lastObservedUserIdRef.current = nextUserId;
      if (active) {
        timelineFollow.anchorToTurn(nextUserId);
      }
    } else if (!nextUserId) {
      lastObservedUserIdRef.current = null;
    }
  }, [active, latestTurnInfo.latestUserId, timelineFollow.anchorToTurn]);

  useEffect(() => {
    setErrorDetailsOpen(false);
  }, [tab.bannerError]);

  const pendingApprovalIds = useMemo(
    () =>
      tab.items
        .filter(
          (item): item is AgentCrawlApprovalItem | AgentViewApprovalItem =>
            (item.kind === "crawl-approval" || item.kind === "view-approval") && item.decision === "pending",
        )
        .map((item) => item.id),
    [tab.items],
  );

  useEffect(() => {
    if (!active || pendingApprovalIds.length === 0) {
      setOffscreenApprovalId(null);
      return;
    }
    if (typeof IntersectionObserver === "undefined") {
      setOffscreenApprovalId(null);
      return;
    }

    const visibleMap = new Map<string, boolean>();
    for (const id of pendingApprovalIds) {
      visibleMap.set(id, true);
    }

    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          visibleMap.set(entry.target.id, entry.isIntersecting);
        }
        const firstOffscreen = pendingApprovalIds.find((id) => visibleMap.get(id) === false) ?? null;
        setOffscreenApprovalId(firstOffscreen);
      },
      { root: scrollRef.current, threshold: 0.1 },
    );

    for (const id of pendingApprovalIds) {
      const node = document.getElementById(id);
      if (node) observer.observe(node);
    }

    return () => observer.disconnect();
  }, [active, pendingApprovalIds]);

  const rawMentionMatch = useMemo(() => findMentionMatch(tab.draft, mentionCursor), [tab.draft, mentionCursor]);

  const mentionMatch = useMemo(() => {
    if (!rawMentionMatch) return null;
    if (mentionDismissedAt === rawMentionMatch.start) return null;
    return rawMentionMatch;
  }, [rawMentionMatch, mentionDismissedAt]);

  const mentionChoices = useMemo(() => {
    if (!mentionMatch) return [];
    return contextChoices.filter((chip) => matchesContextQuery(chip, mentionMatch.query));
  }, [contextChoices, mentionMatch]);

  useEffect(() => {
    setMentionActiveIndex(0);
  }, [mentionMatch?.start, mentionMatch?.query]);

  useEffect(() => {
    if (!rawMentionMatch || (mentionDismissedAt !== null && rawMentionMatch.start !== mentionDismissedAt)) {
      setMentionDismissedAt(null);
    }
  }, [rawMentionMatch, mentionDismissedAt]);

  useLayoutEffect(() => {
    if (!active) return;
    syncTextareaHeight(inputRef.current, COMPOSER_MIN_HEIGHT_PX, COMPOSER_MAX_HEIGHT_PX);
  }, [active, tab.draft]);

  const restoreComposerFocus = useCallback(() => {
    if (!active) return;
    queueMicrotask(() => {
      if (hasOpenOverlay()) return;
      inputRef.current?.focus();
    });
  }, [active]);

  useEffect(() => {
    if (!active || keyboardFocusIsOnChrome(currentId)) return;
    if (tab.items.length === 0) {
      inputRef.current?.focus();
    }
  }, [active, currentId, tab.items.length]);

  useEffect(() => {
    if (!pendingJumpItemId) return;
    const target = document.getElementById(pendingJumpItemId);
    if (target) {
      timelineFollow.scrollToElement(target, "start");
      setPendingJumpItemId(null);
    }
  }, [expandedFolds, pendingJumpItemId, timelineFollow.scrollToElement]);

  function handleSelectMention(chip: AgentContextChip) {
    if (!mentionMatch) return;
    addAgentContext(currentId, chip);
    const { text, caret } = replaceMentionToken(
      tab.draft,
      mentionMatch,
      chip.kind === "view" ? chip.label : "",
    );
    setAgentDraft(currentId, text);
    setMentionCursor(caret);
    setMentionDismissedAt(null);
    queueMicrotask(() => {
      const el = inputRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange?.(caret, caret);
      }
    });
  }

  function handleSubmit() {
    const trimmed = tab.draft.trim();
    if (!trimmed) return;
    if (busy) {
      enqueueAgentPrompt(currentId, trimmed, tab.contexts);
      setMentionCursor(0);
      restoreComposerFocus();
      return;
    }
    if (!selectedHarness) return;
    setMentionCursor(0);
    void sendAgentPrompt(currentId, trimmed, selectedHarness.id);
    restoreComposerFocus();
  }

  function handleStop() {
    void cancelAgentTurn(currentId);
    restoreComposerFocus();
  }

  function handlePermissionDecision(requestId: string, allow: boolean, sessionId?: string | null) {
    void respondAgentPermission(currentId, requestId, allow, sessionId);
    restoreComposerFocus();
  }

  function handleComposerKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (mentionMatch) {
      if (event.key === "ArrowDown") {
        if (mentionChoices.length > 0) {
          event.preventDefault();
          setMentionActiveIndex((current) => (current + 1) % mentionChoices.length);
        }
        return;
      }
      if (event.key === "ArrowUp") {
        if (mentionChoices.length > 0) {
          event.preventDefault();
          setMentionActiveIndex((current) => (current - 1 + mentionChoices.length) % mentionChoices.length);
        }
        return;
      }
      if ((event.key === "Enter" || event.key === "Tab") && !event.shiftKey && !event.nativeEvent.isComposing) {
        if (mentionChoices.length > 0) {
          event.preventDefault();
          const chosen = mentionChoices[Math.min(mentionActiveIndex, mentionChoices.length - 1)];
          if (chosen) handleSelectMention(chosen);
          return;
        }
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setMentionDismissedAt(mentionMatch.start);
        return;
      }
    }

    if (timelineFollow.handleComposerNavigationKey(event)) {
      return;
    }

    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      handleSubmit();
    }
  }

  function handleJumpTo(itemId: string) {
    timelineFollow.releaseFollow();
    const foldId = findFoldGroupForItem(timelineEntries, itemId);
    if (foldId && !expandedFolds.has(foldId)) {
      setExpandedFolds((prev) => {
        const next = new Set(prev);
        next.add(foldId);
        return next;
      });
      setPendingJumpItemId(itemId);
      return;
    }
    const target = document.getElementById(itemId);
    if (target) {
      timelineFollow.scrollToElement(target, "start");
    }
  }

  function handleToggleFold(foldId: string) {
    const scrollEl = scrollRef.current;
    const savedTop = scrollEl?.scrollTop ?? 0;
    setExpandedFolds((prev) => {
      const next = new Set(prev);
      if (next.has(foldId)) {
        next.delete(foldId);
      } else {
        next.add(foldId);
      }
      return next;
    });
    if (scrollEl) {
      timelineFollow.holdProgrammaticScroll(() => {
        scrollEl.scrollTop = savedTop;
      });
    }
  }

  function handleStarterPick(starter: string) {
    setAgentDraft(currentId, starter);
    setMentionCursor(starter.length);
    inputRef.current?.focus();
  }

  const clampedMentionIndex =
    mentionChoices.length > 0 ? Math.min(mentionActiveIndex, mentionChoices.length - 1) : 0;
  const offscreenApprovalItem = useMemo(
    () => (offscreenApprovalId ? tab.items.find((item) => item.id === offscreenApprovalId) ?? null : null),
    [offscreenApprovalId, tab.items],
  );
  const showJumpToLatest = timelineFollow.showJumpToLatest && !(pendingApproval && offscreenApprovalId === null);
  const errorDetails = bannerErrorDetails(tab.bannerError);

  return (
    <div id={`research-panel-${currentId}-agent`} role="tabpanel" hidden={!active} className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="pointer-events-none absolute top-4 right-5 z-20 flex justify-end">
          <OutputsIsland
            outputs={outputs}
            scope={scope}
            onJumpTo={handleJumpTo}
            onOpenSql={(sql) => openSql(sql)}
            onOpenCrawls={() => openOperational("crawls")}
            onToggleCrawlWatch={(itemId) => toggleAgentCrawlWatch(currentId, itemId)}
          />
        </div>

        <div
          ref={scrollRef}
          data-agent-timeline="true"
          data-following={timelineFollow.following ? "true" : "false"}
          className={`min-h-0 flex-1 overflow-y-auto ${hasOutputs ? "lg:max-[1419px]:pr-[316px]" : ""}`}
        >
          <div ref={contentRef} className="mx-auto flex w-full max-w-3xl flex-col gap-4 px-6 pt-6 pb-12">
            {tab.items.length === 0 && (
              <div className="flex flex-col items-center py-10 text-center">
                {noHarnessAvailable ? (
                  <NoHarnessCard
                    harnesses={harnesses}
                    error={
                      harnessesQuery.isError
                        ? harnessesQuery.error instanceof Error
                          ? harnessesQuery.error.message
                          : String(harnessesQuery.error)
                        : null
                    }
                    busy={harnessesQuery.isFetching}
                    onRescan={rescanHarnesses}
                    onOpenBrowse={() => setResearchView("browse", currentId)}
                  />
                ) : (
                  <div className="max-w-lg space-y-3">
                    <div className="mx-auto flex size-9 items-center justify-center rounded-full border bg-panel text-foreground">
                      <AgentIcon className="size-4" aria-hidden="true" />
                    </div>
                    <div className="space-y-1">
                      <h1 className="text-sm font-semibold text-foreground">
                        {tab.task === "viewAuthor"
                          ? "Extract to View"
                          : tab.contexts.length > 0
                            ? "Ask Agent about your attached context"
                            : "Investigate the corpus with Agent"}
                      </h1>
                      <p className="text-xs text-muted-foreground">
                        {tab.contexts.length > 0
                          ? "Your attached context chips below will be sent with your next message."
                          : "Run read-only SQL, inspect pages, generate inline charts or maps, and request crawls with your approval."}
                      </p>
                    </div>
                    {tab.contexts.length === 0 ? (
                      <div className="flex flex-wrap justify-center gap-1.5 pt-1">
                        {liveChips.length > 0
                          ? liveChips.map((chip) => (
                              <button
                                key={chip.key}
                                type="button"
                                title={chip.title}
                                onClick={() => handleStarterPick(chip.prompt)}
                                className="rounded-full bg-secondary px-3 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                              >
                                {chip.label}
                              </button>
                            ))
                          : STARTER_PROMPTS.map((starter) => (
                              <button
                                key={starter}
                                type="button"
                                onClick={() => handleStarterPick(starter)}
                                className="rounded-full bg-secondary px-3 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                              >
                                {starter}
                              </button>
                            ))}
                      </div>
                    ) : tab.task === "chat" && tab.contexts.some((chip) => chip.kind === "browse") ? (
                      <div className="flex flex-wrap justify-center gap-1.5 pt-1">
                        {PAGE_CONTEXT_STARTERS.map((starter) => (
                          <button
                            key={starter}
                            type="button"
                            onClick={() => handleStarterPick(starter)}
                            className="rounded-full bg-secondary px-3 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                          >
                            {starter}
                          </button>
                        ))}
                      </div>
                    ) : null}
                  </div>
                )}
              </div>
            )}

              {timelineEntries.map((entry) => {
                if (entry.kind === "fold") {
                  return (
                    <WorkLogFoldRow
                      key={entry.id}
                      group={entry}
                      expanded={expandedFolds.has(entry.id)}
                      onToggle={() => handleToggleFold(entry.id)}
                      onOpenSql={(sql) => openSql(sql)}
                    />
                  );
                }

                if (entry.kind === "crawl-request") {
                  return (
                    <CrawlRequestCard
                      key={entry.crawls[0].id}
                      crawls={entry.crawls}
                      approved={entry.approved}
                      scope={scope}
                      onOpenCrawls={() => openOperational("crawls")}
                      onToggleWatch={(itemIds) => itemIds.forEach((itemId) => toggleAgentCrawlWatch(currentId, itemId))}
                    />
                  );
                }

                const { item } = entry;
                if (item.kind === "user") {
                  return (
                    <div key={item.id} id={item.id} className="flex justify-end not-first:mt-4">
                      <div className="max-w-[80%] space-y-1.5 rounded-2xl bg-accent px-3.5 py-2.5 text-[14px] text-foreground dark:bg-selected">
                        {item.contexts.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {item.contexts.map((chip) => (
                              <ContextChipPill key={chip.id} chip={chip} />
                            ))}
                          </div>
                        )}
                        <p className="whitespace-pre-wrap select-text">{item.text}</p>
                      </div>
                    </div>
                  );
                }

                if (item.kind === "assistant") {
                  return (
                    <article key={item.id} id={item.id} className="space-y-1.5 py-1">
                      <AssistantMarkdown
                        text={item.text}
                        streaming={item.streaming}
                        onOpenUrl={(url, newResearch) => openBrowse(url, { newResearch })}
                        onOpenSql={(sql, newResearch) => openSql(sql, { newResearch })}
                      />
                    </article>
                  );
                }

                if (item.kind === "sql") {
                  return <SqlWorkRow key={item.id} item={item} onOpenSql={(sql) => openSql(sql)} />;
                }

                if (item.kind === "tool") {
                  return <StatusWorkRow key={item.id} item={item} />;
                }

                if (item.kind === "crawl-approval") {
                  return (
                    <CrawlApprovalCard
                      key={item.id}
                      item={item}
                      onDecision={(allow) => handlePermissionDecision(item.requestId, allow, item.sessionId)}
                      onQuickReply={(draftText) => {
                        handlePermissionDecision(item.requestId, false, item.sessionId);
                        if (!tab.draft.trim()) {
                          setAgentDraft(currentId, draftText);
                        }
                        restoreComposerFocus();
                      }}
                    />
                  );
                }

                if (item.kind === "view-approval") {
                  return (
                    <ViewApprovalCard
                      key={item.id}
                      item={item}
                      onOpenSql={(sql) => openSql(sql)}
                      onDecision={(allow) => handlePermissionDecision(item.requestId, allow, item.sessionId)}
                    />
                  );
                }

                if (item.kind === "crawl-status") {
                  return (
                    <CrawlStatusCard
                      key={item.id}
                      item={item}
                      scope={scope}
                      onOpenCrawls={() => openOperational("crawls")}
                      onToggleWatch={() => toggleAgentCrawlWatch(currentId, item.id)}
                    />
                  );
                }

                if (item.kind === "crawl-wakeup") {
                  return (
                    <div
                      key={item.id}
                      id={item.id}
                      role="status"
                      data-crawl-wakeup={item.crawlKeys.join(" ")}
                      className="my-1 flex items-center gap-2.5 text-[11px] text-muted-foreground"
                    >
                      <span aria-hidden="true" className="h-px flex-1 bg-border" />
                      <span className="inline-flex items-center gap-1.5 rounded-full border bg-panel px-2.5 py-0.5 text-foreground">
                        <StateDot tone="success" />
                        <span>{item.summary}</span>
                      </span>
                      <span aria-hidden="true" className="h-px flex-1 bg-border" />
                    </div>
                  );
                }

                return (
                  <div key={item.id} id={item.id}>
                    <VisualCard
                      itemId={item.id}
                      visual={item.visual}
                      scope={scope}
                      sqlNumber={item.sqlNumber}
                      onOpenSql={(sql, newResearch) => openSql(sql, { newResearch })}
                      onOpenUrl={(url, newResearch) => openBrowse(url, { newResearch })}
                      onResolved={(summary) => updateAgentVisualSummary(currentId, item.id, summary)}
                    />
                  </div>
                );
              })}

              {busy && (
                <LiveActivityRow
                  items={tab.items}
                  statusMessage={tab.statusMessage}
                  startedAt={tab.activeTurnStartedAt}
                  paused={pendingApproval}
                />
              )}

              {tab.sessionStatus === "closed" && tab.items.length > 0 && (
                <p role="status" className="text-xs text-muted-foreground">
                  Session ended. Send a message to start a new session.
                </p>
              )}

              {timelineFollow.anchorSpacerMinHeight > 0 && (
                <div
                  data-anchor-spacer="true"
                  aria-hidden="true"
                  style={{ minHeight: `${timelineFollow.anchorSpacerMinHeight}px` }}
                />
              )}
            </div>
          </div>

          <div
            className={`relative shrink-0 bg-background px-6 pt-2 pb-5 ${hasOutputs ? "lg:max-[1419px]:pr-[316px]" : ""}`}
          >
            {!mentionMatch && (offscreenApprovalId !== null || showJumpToLatest) && (
              <div className="pointer-events-none absolute -top-11 right-0 left-0 z-20 flex justify-center gap-2 px-4">
                {offscreenApprovalId !== null && (
                  <button
                    type="button"
                    onPointerDown={(event) => event.preventDefault()}
                    onClick={() => handleJumpTo(offscreenApprovalId)}
                    className="pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-border bg-popover px-3 py-1 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent"
                  >
                    <ShieldAlert className="size-3.5 text-warning-foreground" aria-hidden="true" />
                    <span>
                      {offscreenApprovalItem?.kind === "view-approval"
                        ? "Review view request"
                        : offscreenApprovalItem?.kind === "crawl-approval" &&
                            offscreenApprovalItem.toolName !== "mcp__owc__crawl" &&
                            offscreenApprovalItem.toolName !== "crawl"
                          ? "Review tool request"
                          : "Review crawl request"}
                    </span>
                    <ArrowUp className="size-3 text-muted-foreground" aria-hidden="true" />
                  </button>
                )}
                {showJumpToLatest && (
                  <button
                    type="button"
                    onPointerDown={(event) => event.preventDefault()}
                    onClick={() => timelineFollow.jumpToLatest("smooth")}
                    className="pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-border bg-popover px-3 py-1 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent"
                  >
                    <ArrowDown className="size-3 text-muted-foreground" aria-hidden="true" />
                    <span>Jump to latest</span>
                  </button>
                )}
              </div>
            )}

            {tab.bannerError && (
              <div
                role="alert"
                data-agent-error-banner="true"
                className="mx-auto mb-2 w-full max-w-3xl rounded-lg border border-border/80 bg-card px-3 py-2 text-xs shadow-xs"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-1 items-start gap-2">
                    <AlertTriangle
                      className="mt-0.5 size-3.5 shrink-0 text-destructive-foreground"
                      aria-hidden="true"
                    />
                    <span className="min-w-0 flex-1 text-foreground wrap-anywhere select-text">
                      {tab.bannerError.message}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {errorDetails && (
                      <Button
                        type="button"
                        size="xs"
                        variant="ghost"
                        aria-expanded={errorDetailsOpen}
                        onClick={() => setErrorDetailsOpen((current) => !current)}
                        className="h-5 px-1.5 text-[11px] text-muted-foreground"
                      >
                        {errorDetailsOpen ? (
                          <ChevronDown className="size-3" aria-hidden="true" />
                        ) : (
                          <ChevronRight className="size-3" aria-hidden="true" />
                        )}
                        Details
                      </Button>
                    )}
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      onClick={() => dismissAgentBannerError(currentId)}
                      className="h-5 px-1.5 text-[11px] text-muted-foreground"
                    >
                      Dismiss
                    </Button>
                  </div>
                </div>
                {errorDetailsOpen && errorDetails && (
                  <pre className="mt-2 max-h-40 overflow-auto rounded border border-border/60 bg-panel px-2.5 py-2 font-mono text-[11px] text-muted-foreground whitespace-pre-wrap wrap-anywhere select-text">
                    {errorDetails}
                  </pre>
                )}
              </div>
            )}

            {tab.task === "viewAuthor" && (
              <p role="status" className="mx-auto mb-2 w-full max-w-3xl px-3 text-xs text-muted-foreground">
                Extract to View: OWC lets this chat run SQL and, if you approve, save a view. For anything else, start a new research.
              </p>
            )}

            {tab.modelNotice && (
              <p role="status" className="mx-auto mb-2 w-full max-w-3xl px-3 text-xs text-muted-foreground">
                {tab.modelNotice}
              </p>
            )}

            {tab.queuedPrompts.length > 0 && (
              <div className="mx-auto mb-2 flex w-full max-w-3xl flex-col gap-1">
                {tab.queuedPrompts.map((queued) => (
                  <div
                    key={queued.id}
                    data-queued-prompt={queued.id}
                    className="flex items-center justify-between gap-2 rounded-lg border border-border/70 bg-panel px-2.5 py-1 text-xs"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-1.5">
                      <span className="shrink-0 font-medium text-muted-foreground">Queued:</span>
                      <span className="min-w-0 flex-1 truncate text-foreground">
                        {queued.crawlWakeup ? queued.crawlWakeup.summary : queued.text}
                      </span>
                      {queued.contexts.length > 0 && (
                        <span className="shrink-0 text-[11px] text-muted-foreground tabular-nums">
                          +{count(queued.contexts.length, "context")}
                        </span>
                      )}
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {!queued.crawlWakeup && (
                        <Button
                          type="button"
                          size="xs"
                          variant="ghost"
                          aria-label={`Edit queued message: ${queued.text}`}
                          onClick={() => {
                            editQueuedPrompt(currentId, queued.id);
                            restoreComposerFocus();
                          }}
                          className="h-5 px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
                        >
                          <Pencil className="size-3" aria-hidden="true" />
                          Edit
                        </Button>
                      )}
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        aria-label={`Remove queued message: ${queued.crawlWakeup ? queued.crawlWakeup.summary : queued.text}`}
                        title="Remove queued message"
                        onClick={() => removeQueuedPrompt(currentId, queued.id)}
                        className="size-5 text-muted-foreground hover:text-foreground"
                      >
                        <X className="size-3" />
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}

            {!(noHarnessAvailable && tab.items.length === 0) && (
            <form
              className="relative mx-auto w-full max-w-3xl rounded-[20px] border border-border bg-card px-5 py-4 transition-colors focus-within:border-input"
              onSubmit={(event) => {
                event.preventDefault();
                handleSubmit();
              }}
            >
              {mentionMatch && (
                <div
                  role="listbox"
                  aria-label="Attach context"
                  className="absolute right-2 bottom-full left-2 z-30 mb-1.5 max-h-56 overflow-y-auto rounded-lg border bg-popover p-1 text-xs text-popover-foreground shadow-lg"
                >
                  {mentionChoices.length > 0 ? (
                    mentionChoices.map((chip, index) => {
                      const selected = index === clampedMentionIndex;
                      return (
                        <button
                          key={chip.id}
                          type="button"
                          role="option"
                          aria-selected={selected}
                          onMouseDown={(event) => event.preventDefault()}
                          onMouseEnter={() => setMentionActiveIndex(index)}
                          onClick={() => handleSelectMention(chip)}
                          className={`flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left ${
                            selected ? "bg-accent text-foreground" : "text-foreground hover:bg-accent/60"
                          }`}
                        >
                          <ContextIcon kind={chip.kind} className="size-3.5 shrink-0 text-muted-foreground" />
                          <span className="min-w-0 flex-1 truncate font-medium">{chip.label}</span>
                          <span className="shrink-0 text-[11px] text-muted-foreground">
                            {chip.kind === "browse" ? "Browse" : chip.kind === "view" ? "View" : "SQL"}
                          </span>
                        </button>
                      );
                    })
                  ) : (
                    <div className="px-2 py-1.5 text-muted-foreground">No matching context</div>
                  )}
                </div>
              )}

              {tab.contexts.length > 0 && (
                <div className="mb-2 flex flex-wrap items-center gap-1.5">
                  {tab.contexts.map((chip) => (
                    <ContextChipPill
                      key={chip.id}
                      chip={chip}
                      onRemove={() => removeAgentContext(currentId, chip.id)}
                    />
                  ))}
                </div>
              )}

              <textarea
                ref={inputRef}
                rows={2}
                aria-label="Ask Agent"
                placeholder={
                  busy
                    ? "Queue a follow-up message (Enter to queue, @ to attach context)…"
                    : tab.items.length > 0
                      ? "Ask a follow-up, or type @ to attach context…"
                      : "Ask about your saved pages, or type @ to attach context…"
                }
                value={tab.draft}
                onChange={(event) => {
                  const nextValue = event.target.value;
                  const nextCursor = event.target.selectionStart ?? nextValue.length;
                  setMentionCursor(nextCursor);
                  setAgentDraft(currentId, nextValue);
                }}
                onSelect={(event) => {
                  const target = event.currentTarget;
                  setMentionCursor(target.selectionStart ?? target.value.length);
                }}
                onKeyDown={handleComposerKeyDown}
                className="min-h-[44px] max-h-52 w-full resize-none bg-transparent text-[14px] leading-relaxed text-foreground outline-none placeholder:text-muted-foreground"
              />

              <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        className="text-muted-foreground hover:text-foreground"
                      >
                        <Plus />
                        Context
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="start" className="max-w-72 min-w-56">
                      {contextChoices.length > 0 ? (
                        contextChoices.map((chip) => (
                          <DropdownMenuItem key={chip.id} onSelect={() => addAgentContext(currentId, chip)}>
                            <ContextIcon kind={chip.kind} />
                            <span className="truncate">{chip.label}</span>
                          </DropdownMenuItem>
                        ))
                      ) : (
                        <DropdownMenuItem disabled>No context available</DropdownMenuItem>
                      )}
                    </DropdownMenuContent>
                  </DropdownMenu>
                </div>

                <div className="flex items-center gap-2">
                  {harnessesQuery.isPending ? (
                    <span className="inline-flex items-center gap-2 text-xs text-muted-foreground">
                      <LoadingTiles />
                      Checking harnesses…
                    </span>
                  ) : selectedHarness ? (
                    <HarnessPicker
                      harnesses={availableHarnesses}
                      selected={selectedHarness}
                      model={tab.model ?? loadModel(selectedHarness.id)}
                      locked={tab.sessionId !== null || busy}
                      onSelectHarness={(id) => setAgentHarness(currentId, id)}
                      onSelectModel={(model) => setAgentModel(currentId, selectedHarness.id, model)}
                    />
                  ) : (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={harnessesQuery.isFetching}
                      onClick={rescanHarnesses}
                    >
                      <RefreshCw className={harnessesQuery.isFetching ? "animate-spin" : undefined} />
                      Rescan harnesses
                    </Button>
                  )}

                  {busy ? (
                    <>
                      <Button
                        type="submit"
                        size="icon"
                        aria-label="Queue"
                        title="Queue follow-up"
                        disabled={!tab.draft.trim()}
                        className="rounded-full"
                      >
                        <ArrowUp />
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={handleStop}
                      >
                        <Square />
                        Stop
                      </Button>
                    </>
                  ) : (
                    <Button
                      type="submit"
                      size="icon"
                      aria-label="Send"
                      title="Send"
                      disabled={!tab.draft.trim() || !selectedHarness}
                      className="rounded-full"
                    >
                      <ArrowUp />
                    </Button>
                  )}
                </div>
              </div>
            </form>
            )}
          </div>
        </div>
    </div>
  );
}
