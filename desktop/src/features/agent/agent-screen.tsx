import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronRight,
  Compass,
  Globe,
  Loader2,
  Plus,
  RefreshCw,
  SendHorizontal,
  Sparkles,
  Square,
  SquareTerminal,
  X,
} from "lucide-react";
import { type KeyboardEvent, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { useTabs } from "@/app/tabs";
import { type WorkspaceTab, tabElementId } from "@/app/tabs-state";
import { OwcLogo } from "@/components/brand/owc-logo";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Select } from "@/components/ui/select";
import { agentBridge, type HarnessInfo } from "@/features/agent/bridge";
import { CrawlApprovalCard, CrawlStatusCard } from "@/features/agent/crawl-card";
import { OutputsIsland } from "@/features/agent/outputs-island";
import {
  type AgentContextChip,
  type AgentSqlItem,
  type AgentTab,
  type AgentToolItem,
  buildBrowseContextChip,
  buildSqlContextChip,
  collectOutputs,
  isBlankAgentStartPage,
} from "@/features/agent/state";
import { VisualCard } from "@/features/agent/visual-card";
import { count } from "@/lib/text";

const STARTER_PROMPTS = [
  "Summarise what sites and pages are in the corpus",
  "Chart captured pages by site",
  "Check crawl status and indexing progress",
] as const;

function keyboardFocusIsOnTab(tabId: string): boolean {
  const focused = document.activeElement;
  return focused?.id === tabElementId(tabId) && focused.matches(":focus-visible");
}

function openTabContextChoices(
  tabs: readonly WorkspaceTab[],
  currentTabId: string,
  attached: readonly AgentContextChip[],
): AgentContextChip[] {
  const attachedIds = new Set(attached.map((chip) => chip.id));
  const choices: AgentContextChip[] = [];

  for (const item of tabs) {
    if (item.id === currentTabId) continue;
    if (item.kind === "browse" && item.view.kind === "page") {
      const chip = buildBrowseContextChip({
        url: item.view.hit.url,
        site: item.view.hit.site,
        title: item.view.hit.title,
        observedAt: item.view.hit.observedAt,
      });
      if (!attachedIds.has(chip.id)) {
        attachedIds.add(chip.id);
        choices.push(chip);
      }
    } else if (item.kind === "sql" && item.sql.trim().length > 0) {
      const summary =
        item.run.status === "done"
          ? `${count(item.run.result.rows.length, "row")} · ${item.run.result.coverage}`
          : null;
      const error = item.run.status === "failed" ? item.run.message : null;
      const chip = buildSqlContextChip({
        sql: item.sql,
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

  return choices;
}

function renderInlineMarkdown(text: string, onOpenUrl: (url: string) => void): ReactNode[] {
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"')]+)/g;
  const parts: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let key = 0;

  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parts.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      parts.push(
        <code key={key++} className="rounded bg-muted px-1 py-0.5 font-mono text-[12px]">
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith("**") && token.endsWith("**")) {
      parts.push(
        <strong key={key++} className="font-semibold text-foreground">
          {token.slice(2, -2)}
        </strong>,
      );
    } else if (match[2] && match[3]) {
      const url = match[3];
      parts.push(
        <button
          key={key++}
          type="button"
          onClick={() => onOpenUrl(url)}
          title={`Browse ${url}`}
          className="inline-flex items-baseline gap-0.5 text-left font-medium text-info-foreground underline decoration-info-foreground/50 underline-offset-2 hover:decoration-current"
        >
          <span>{match[2]}</span>
          <ArrowUpRight className="inline size-3 shrink-0 self-center" aria-hidden="true" />
        </button>,
      );
    } else {
      const cleaned = token.replace(/[.,;:!?]+$/, "");
      const trailing = token.slice(cleaned.length);
      parts.push(
        <button
          key={key++}
          type="button"
          onClick={() => onOpenUrl(cleaned)}
          title={`Browse ${cleaned}`}
          className="inline-flex items-baseline gap-0.5 text-left font-mono text-[12px] text-info-foreground underline decoration-info-foreground/50 underline-offset-2 hover:decoration-current"
        >
          <span>{cleaned}</span>
        </button>,
      );
      if (trailing) parts.push(trailing);
    }
    lastIndex = pattern.lastIndex;
  }

  if (lastIndex < text.length) {
    parts.push(text.slice(lastIndex));
  }
  return parts;
}

function AssistantMarkdown({ text, onOpenUrl }: { text: string; onOpenUrl: (url: string) => void }) {
  const lines = text.split("\n");
  const blocks: ReactNode[] = [];
  let index = 0;
  let blockKey = 0;

  while (index < lines.length) {
    const line = lines[index];
    if (line.trim() === "") {
      index += 1;
      continue;
    }

    if (line.trimStart().startsWith("```")) {
      const codeLines: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trimStart().startsWith("```")) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      blocks.push(
        <pre
          key={blockKey++}
          className="overflow-x-auto rounded-md border bg-panel px-3 py-2 font-mono text-xs text-foreground select-text"
        >
          <code>{codeLines.join("\n")}</code>
        </pre>,
      );
      continue;
    }

    const headingMatch = /^(#{1,3})\s+(.*)$/.exec(line);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const content = renderInlineMarkdown(headingMatch[2], onOpenUrl);
      blocks.push(
        <p
          key={blockKey++}
          className={
            level === 1
              ? "text-sm font-semibold text-foreground"
              : level === 2
                ? "text-[13px] font-semibold text-foreground"
                : "text-xs font-semibold text-foreground"
          }
        >
          {content}
        </p>,
      );
      index += 1;
      continue;
    }

    if (/^\s*[-*]\s+/.test(line)) {
      const listItems: string[] = [];
      while (index < lines.length && /^\s*[-*]\s+/.test(lines[index])) {
        listItems.push(lines[index].replace(/^\s*[-*]\s+/, ""));
        index += 1;
      }
      blocks.push(
        <ul key={blockKey++} className="list-disc space-y-1 pl-5">
          {listItems.map((entry, itemIndex) => (
            <li key={itemIndex}>{renderInlineMarkdown(entry, onOpenUrl)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    if (/^\s*\d+\.\s+/.test(line)) {
      const listItems: string[] = [];
      while (index < lines.length && /^\s*\d+\.\s+/.test(lines[index])) {
        listItems.push(lines[index].replace(/^\s*\d+\.\s+/, ""));
        index += 1;
      }
      blocks.push(
        <ol key={blockKey++} className="list-decimal space-y-1 pl-5">
          {listItems.map((entry, itemIndex) => (
            <li key={itemIndex}>{renderInlineMarkdown(entry, onOpenUrl)}</li>
          ))}
        </ol>,
      );
      continue;
    }

    const paraLines: string[] = [];
    while (
      index < lines.length &&
      lines[index].trim() !== "" &&
      !lines[index].trimStart().startsWith("```") &&
      !/^(#{1,3})\s+/.test(lines[index]) &&
      !/^\s*[-*]\s+/.test(lines[index]) &&
      !/^\s*\d+\.\s+/.test(lines[index])
    ) {
      paraLines.push(lines[index]);
      index += 1;
    }
    blocks.push(
      <p key={blockKey++} className="leading-relaxed">
        {renderInlineMarkdown(paraLines.join(" "), onOpenUrl)}
      </p>,
    );
  }

  return <div className="space-y-2 text-[13px] text-foreground select-text">{blocks}</div>;
}

function SqlToolCard({
  item,
  onOpenSql,
}: {
  item: AgentSqlItem;
  onOpenSql: (sql: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);

  const summaryDetail =
    item.status === "running"
      ? "Running…"
      : item.status === "failed"
        ? "Failed"
        : item.totalRows !== null && item.totalRows !== undefined
          ? count(item.totalRows, "row")
          : "Completed";

  return (
    <section
      id={item.id}
      aria-label={`SQL #${item.sqlNumber}`}
      className="rounded-lg border bg-card text-xs shadow-xs"
    >
      <div className="flex items-center gap-2 px-3 py-2">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-w-0 flex-1 items-center gap-2 text-left"
        >
          {expanded ? (
            <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          ) : (
            <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          {item.status === "running" ? (
            <Loader2 className="size-3.5 shrink-0 animate-spin text-muted-foreground" aria-hidden="true" />
          ) : (
            <SquareTerminal className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          )}
          <span className="shrink-0 font-mono font-semibold text-foreground">SQL #{item.sqlNumber}</span>
          <span className="shrink-0 text-muted-foreground tabular-nums">· {summaryDetail}</span>
          {item.indexingUncertain && (
            <span className="inline-flex shrink-0 items-center gap-1 text-warning-foreground">
              <AlertTriangle className="size-3" aria-hidden="true" />
              Partial
            </span>
          )}
          {item.query && (
            <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground">
              {item.query.replace(/\s+/g, " ").trim()}
            </span>
          )}
        </button>
        {item.query && (
          <Button type="button" size="xs" variant="outline" onClick={() => onOpenSql(item.query)}>
            SQL
            <ArrowUpRight />
          </Button>
        )}
      </div>

      {expanded && (
        <div className="space-y-2 border-t bg-panel px-3 py-2.5">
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
    </section>
  );
}

function StatusToolCard({ item }: { item: AgentToolItem }) {
  const [expanded, setExpanded] = useState(false);

  return (
    <section id={item.id} aria-label={item.summary} className="rounded-lg border bg-card text-xs">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((current) => !current)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left"
      >
        {expanded ? (
          <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        ) : (
          <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        )}
        {item.status === "running" ? (
          <Loader2 className="size-3.5 shrink-0 animate-spin text-muted-foreground" aria-hidden="true" />
        ) : item.status === "failed" ? (
          <AlertTriangle className="size-3.5 shrink-0 text-destructive-foreground" aria-hidden="true" />
        ) : (
          <Check className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        )}
        <span className="min-w-0 flex-1 truncate text-muted-foreground">{item.summary}</span>
      </button>
      {expanded && item.detail && (
        <pre className="max-h-48 overflow-auto border-t bg-panel px-3 py-2 font-mono text-[11px] text-muted-foreground whitespace-pre-wrap select-text">
          {item.detail}
        </pre>
      )}
    </section>
  );
}

function NoHarnessCard({
  harnesses,
  error,
  busy,
  onRescan,
}: {
  harnesses: readonly HarnessInfo[];
  error: string | null;
  busy: boolean;
  onRescan: () => void;
}) {
  return (
    <section
      aria-label="AI harness setup"
      className="w-full max-w-xl rounded-lg border bg-card p-5 text-left text-xs shadow-xs"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="space-y-1">
          <h2 className="text-sm font-semibold text-foreground">No AI harness found</h2>
          <p className="leading-relaxed text-muted-foreground">
            The Agent tab connects to a local AI harness on this computer (such as Claude Code) using your own account
            or API key.
          </p>
        </div>
        <Button type="button" size="xs" variant="outline" disabled={busy} onClick={onRescan}>
          <RefreshCw className={busy ? "animate-spin" : undefined} />
          Rescan
        </Button>
      </div>

      {error && (
        <p role="alert" className="mt-3 font-mono text-[11px] text-destructive-foreground wrap-anywhere">
          {error}
        </p>
      )}

      {harnesses.length > 0 ? (
        <ul className="mt-3 space-y-1.5 rounded-md border bg-panel p-3">
          {harnesses.map((harness) => (
            <li key={harness.id} className="flex flex-wrap items-baseline justify-between gap-2">
              <span className="font-medium text-foreground">{harness.displayName}</span>
              <span className="text-muted-foreground">{harness.detail}</span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="mt-3 rounded-md border bg-panel p-3 text-muted-foreground">
          Install Claude Code (<code className="font-mono">claude</code>) and sign in, or set{" "}
          <code className="font-mono">OWC_AI_AGENT</code>, then click Rescan.
        </p>
      )}
    </section>
  );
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
      {chip.kind === "browse" ? (
        <Globe className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
      ) : (
        <SquareTerminal className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
      )}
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

export function AgentScreen({ tab, active }: { tab: AgentTab; active: boolean }) {
  const {
    scope,
    tabs,
    openBrowseTab,
    openSqlTab,
    openUtilityTab,
    convertAgentTabToBrowse,
    convertAgentTabToSql,
    setAgentDraft,
    setAgentHarness,
    addAgentContext,
    removeAgentContext,
    sendAgentPrompt,
    cancelAgentTurn,
    respondAgentPermission,
    updateAgentVisualSummary,
  } = useTabs();

  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const startInputRef = useRef<HTMLTextAreaElement | null>(null);
  const threadEndRef = useRef<HTMLDivElement | null>(null);

  const harnessesQuery = useQuery({
    queryKey: ["agent", "harnesses"],
    queryFn: () => agentBridge.harnesses(),
    networkMode: "always",
    staleTime: 30_000,
    retry: false,
  });

  const harnesses = harnessesQuery.data ?? [];
  const availableHarnesses = useMemo(() => harnesses.filter((item) => item.available), [harnesses]);
  const selectedHarness =
    availableHarnesses.find((item) => item.id === tab.harnessId) ?? availableHarnesses[0] ?? null;
  const noHarnessAvailable = !harnessesQuery.isPending && availableHarnesses.length === 0;

  const blankStartPage = isBlankAgentStartPage(tab);
  const busy = tab.sessionStatus === "starting" || tab.sessionStatus === "streaming";
  const outputs = useMemo(() => collectOutputs(tab.items), [tab.items]);
  const contextChoices = useMemo(
    () => openTabContextChoices(tabs, tab.id, tab.contexts),
    [tabs, tab.id, tab.contexts],
  );

  useEffect(() => {
    if (!active || keyboardFocusIsOnTab(tab.id)) return;
    if (blankStartPage) {
      startInputRef.current?.focus();
    } else if (tab.items.length === 0) {
      inputRef.current?.focus();
    }
  }, [active, blankStartPage, tab.id, tab.items.length]);

  useEffect(() => {
    if (active && tab.items.length > 0) {
      threadEndRef.current?.scrollIntoView?.({ block: "end" });
    }
  }, [active, tab.items.length]);

  function handleSend() {
    const trimmed = tab.draft.trim();
    if (!trimmed || busy || !selectedHarness) return;
    void sendAgentPrompt(tab.id, trimmed, selectedHarness.id);
  }

  function handleTextareaKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      handleSend();
    }
  }

  function handleJumpTo(itemId: string) {
    document.getElementById(itemId)?.scrollIntoView?.({ behavior: "smooth", block: "start" });
  }

  function handleStarterPick(starter: string) {
    setAgentDraft(tab.id, starter);
    (blankStartPage ? startInputRef.current : inputRef.current)?.focus();
  }

  return (
    <div hidden={!active} className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {blankStartPage ? (
        active ? (
          <div className="flex flex-1 flex-col items-center justify-center overflow-y-auto px-6 pb-16">
            <div className="flex w-full max-w-2xl flex-col items-center text-center">
              <OwcLogo className="mb-6 h-7 w-auto text-foreground" />
              <div
                role="group"
                aria-label="New tab mode"
                className="mb-4 inline-flex rounded-lg border bg-accent p-0.5"
              >
                <Button
                  type="button"
                  size="xs"
                  variant="segment"
                  aria-pressed={false}
                  onClick={() => convertAgentTabToBrowse(tab.id)}
                  className="h-7 min-w-24 px-3.5"
                >
                  <Compass className="size-3.5" />
                  Browse
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="segment"
                  aria-pressed={false}
                  onClick={() => convertAgentTabToSql(tab.id)}
                  className="h-7 min-w-24 px-3.5"
                >
                  <SquareTerminal className="size-3.5" />
                  SQL
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="segment"
                  aria-pressed={true}
                  onClick={() => startInputRef.current?.focus()}
                  className="h-7 min-w-24 px-3.5"
                >
                  <Sparkles className="size-3.5" />
                  Agent
                </Button>
              </div>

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
                  onRescan={() => void harnessesQuery.refetch()}
                />
              ) : (
                <>
                  <form
                    className="mb-5 w-full rounded-2xl border border-input bg-background p-3 text-left shadow-xs transition-colors focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/25"
                    onSubmit={(event) => {
                      event.preventDefault();
                      handleSend();
                    }}
                  >
                    <textarea
                      ref={startInputRef}
                      rows={3}
                      aria-label="Ask Agent"
                      placeholder="Ask about saved pages, build charts or maps, or plan a crawl…"
                      value={tab.draft}
                      onChange={(event) => setAgentDraft(tab.id, event.target.value)}
                      onKeyDown={handleTextareaKeyDown}
                      className="w-full resize-none bg-transparent text-sm leading-relaxed text-foreground outline-none placeholder:text-muted-foreground"
                    />
                    <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t pt-2">
                      <div className="flex items-center gap-2">
                        {harnessesQuery.isPending ? (
                          <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                            <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                            Checking harnesses…
                          </span>
                        ) : (
                          selectedHarness && (
                            <Select
                              aria-label="AI harness"
                              value={selectedHarness.id}
                              onChange={(event) => setAgentHarness(tab.id, event.target.value)}
                            >
                              {availableHarnesses.map((harness) => (
                                <option key={harness.id} value={harness.id}>
                                  {harness.needsDownload
                                    ? `${harness.displayName} (one-time download)`
                                    : harness.displayName}
                                </option>
                              ))}
                            </Select>
                          )
                        )}
                      </div>
                      <Button
                        type="submit"
                        size="sm"
                        disabled={!tab.draft.trim() || !selectedHarness || busy}
                      >
                        <SendHorizontal />
                        Send
                      </Button>
                    </div>
                  </form>

                  <div className="flex flex-wrap items-center justify-center gap-1.5">
                    <span className="mr-0.5 text-[11px] text-muted-foreground">Try</span>
                    {STARTER_PROMPTS.map((starter) => (
                      <button
                        key={starter}
                        type="button"
                        onClick={() => handleStarterPick(starter)}
                        className="rounded-[var(--control-radius)] border bg-panel px-2.5 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                      >
                        {starter}
                      </button>
                    ))}
                  </div>
                </>
              )}
            </div>
          </div>
        ) : null
      ) : (
        <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="pointer-events-none absolute top-3 right-4 z-20 flex justify-end">
            <OutputsIsland
              outputs={outputs}
              onJumpTo={handleJumpTo}
              onOpenSql={(sql) => openSqlTab(sql)}
            />
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto">
            <div className="mx-auto flex w-full max-w-3xl flex-col gap-3 px-6 pt-5 pb-8">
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
                      onRescan={() => void harnessesQuery.refetch()}
                    />
                  ) : (
                    <div className="max-w-lg space-y-3">
                      <div className="mx-auto flex size-9 items-center justify-center rounded-full border bg-panel text-foreground">
                        <Sparkles className="size-4" aria-hidden="true" />
                      </div>
                      <div className="space-y-1">
                        <h1 className="text-sm font-semibold text-foreground">
                          {tab.contexts.length > 0
                            ? "Ask Agent about your attached context"
                            : "Investigate the corpus with Agent"}
                        </h1>
                        <p className="text-xs text-muted-foreground">
                          {tab.contexts.length > 0
                            ? "Your attached context chips below will be sent with your next message."
                            : "Run read-only SQL, inspect pages, generate inline charts or maps, and request crawls with your approval."}
                        </p>
                      </div>
                      {tab.contexts.length === 0 && (
                        <div className="flex flex-wrap justify-center gap-1.5 pt-1">
                          {STARTER_PROMPTS.map((starter) => (
                            <button
                              key={starter}
                              type="button"
                              onClick={() => handleStarterPick(starter)}
                              className="rounded-[var(--control-radius)] border bg-panel px-2.5 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                            >
                              {starter}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              {tab.items.map((item) => {
                if (item.kind === "user") {
                  return (
                    <div key={item.id} id={item.id} className="flex justify-end">
                      <div className="max-w-[85%] space-y-1.5 rounded-2xl border bg-accent/60 px-3.5 py-2.5 text-[13px] text-foreground">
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
                      <AssistantMarkdown text={item.text} onOpenUrl={(url) => openBrowseTab(url)} />
                      {item.streaming && (
                        <span
                          role="status"
                          className="inline-flex items-center gap-1 text-[11px] text-muted-foreground"
                        >
                          <Loader2 className="size-3 animate-spin" aria-hidden="true" />
                          Responding…
                        </span>
                      )}
                    </article>
                  );
                }

                if (item.kind === "sql") {
                  return <SqlToolCard key={item.id} item={item} onOpenSql={(sql) => openSqlTab(sql)} />;
                }

                if (item.kind === "tool") {
                  return <StatusToolCard key={item.id} item={item} />;
                }

                if (item.kind === "crawl-approval") {
                  return (
                    <CrawlApprovalCard
                      key={item.id}
                      item={item}
                      onDecision={(allow) => void respondAgentPermission(tab.id, item.requestId, allow)}
                    />
                  );
                }

                if (item.kind === "crawl-status") {
                  return (
                    <CrawlStatusCard
                      key={item.id}
                      item={item}
                      scope={scope}
                      onOpenCrawls={() => openUtilityTab("crawls")}
                    />
                  );
                }

                if (item.kind === "visual") {
                  return (
                    <div key={item.id} id={item.id}>
                      <VisualCard
                        visual={item.visual}
                        scope={scope}
                        sqlNumber={item.sqlNumber}
                        onOpenSql={(sql) => openSqlTab(sql)}
                        onOpenUrl={(url) => openBrowseTab(url)}
                        onResolved={(summary) => updateAgentVisualSummary(tab.id, item.id, summary)}
                      />
                    </div>
                  );
                }

                return (
                  <div
                    key={item.id}
                    role="alert"
                    className="rounded-lg border border-destructive/40 bg-panel px-3.5 py-2.5 text-xs text-destructive-foreground select-text"
                  >
                    {item.message}
                  </div>
                );
              })}

              {tab.statusMessage && (
                <div role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                  <span>{tab.statusMessage}</span>
                </div>
              )}

              {tab.sessionStatus === "closed" && tab.items.length > 0 && (
                <p role="status" className="text-xs text-muted-foreground">
                  Session ended. Send a message to start a new session.
                </p>
              )}

              <div ref={threadEndRef} />
            </div>
          </div>

          <div className="shrink-0 border-t bg-background px-4 py-3">
            <form
              className="mx-auto w-full max-w-3xl rounded-xl border border-input bg-card p-2.5 shadow-xs transition-colors focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/25"
              onSubmit={(event) => {
                event.preventDefault();
                handleSend();
              }}
            >
              {tab.contexts.length > 0 && (
                <div className="mb-2 flex flex-wrap items-center gap-1.5">
                  {tab.contexts.map((chip) => (
                    <ContextChipPill
                      key={chip.id}
                      chip={chip}
                      onRemove={() => removeAgentContext(tab.id, chip.id)}
                    />
                  ))}
                </div>
              )}

              <textarea
                ref={inputRef}
                rows={2}
                aria-label="Ask Agent"
                placeholder="Ask a follow-up, build a visualisation, or inspect a site…"
                value={tab.draft}
                onChange={(event) => setAgentDraft(tab.id, event.target.value)}
                onKeyDown={handleTextareaKeyDown}
                className="w-full resize-none bg-transparent text-[13px] leading-relaxed text-foreground outline-none placeholder:text-muted-foreground"
              />

              <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t pt-2">
                <div className="flex flex-wrap items-center gap-2">
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button type="button" size="xs" variant="outline">
                        <Plus />
                        Context
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="start" className="max-w-72 min-w-56">
                      {contextChoices.length > 0 ? (
                        contextChoices.map((chip) => (
                          <DropdownMenuItem key={chip.id} onSelect={() => addAgentContext(tab.id, chip)}>
                            {chip.kind === "browse" ? <Globe /> : <SquareTerminal />}
                            <span className="truncate">{chip.label}</span>
                          </DropdownMenuItem>
                        ))
                      ) : (
                        <DropdownMenuItem disabled>No other open Browse or SQL tabs</DropdownMenuItem>
                      )}
                    </DropdownMenuContent>
                  </DropdownMenu>

                  {harnessesQuery.isPending ? (
                    <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                      <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                      Checking harnesses…
                    </span>
                  ) : selectedHarness ? (
                    <Select
                      aria-label="AI harness"
                      disabled={tab.sessionId !== null || busy}
                      value={selectedHarness.id}
                      onChange={(event) => setAgentHarness(tab.id, event.target.value)}
                    >
                      {availableHarnesses.map((harness) => (
                        <option key={harness.id} value={harness.id}>
                          {harness.needsDownload
                            ? `${harness.displayName} (one-time download)`
                            : harness.displayName}
                        </option>
                      ))}
                    </Select>
                  ) : (
                    <Button
                      type="button"
                      size="xs"
                      variant="outline"
                      disabled={harnessesQuery.isFetching}
                      onClick={() => void harnessesQuery.refetch()}
                    >
                      <RefreshCw className={harnessesQuery.isFetching ? "animate-spin" : undefined} />
                      Rescan harnesses
                    </Button>
                  )}

                  {tab.harnessDisplayName && tab.sessionId && (
                    <span className="text-[11px] text-muted-foreground">Connected: {tab.harnessDisplayName}</span>
                  )}
                </div>

                {busy ? (
                  <Button type="button" size="xs" variant="outline" onClick={() => void cancelAgentTurn(tab.id)}>
                    <Square />
                    Stop
                  </Button>
                ) : (
                  <Button
                    type="submit"
                    size="xs"
                    disabled={!tab.draft.trim() || !selectedHarness}
                  >
                    <SendHorizontal />
                    Send
                  </Button>
                )}
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
