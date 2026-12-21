import { AlertTriangle, Clock, MoreHorizontal, Plus, RefreshCw } from "lucide-react";
import type { ReactNode } from "react";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { OmniboxHit, Scope } from "@/lib/control";
import { count } from "@/lib/text";
import { useFetchNow } from "./fetch-now";
import type { CoverageSummary } from "./history";

export type PageTab = "content" | "links" | "rows";

const PAGE_TABS: readonly { id: PageTab; label: string }[] = [
  { id: "content", label: "Content" },
  { id: "links", label: "Links" },
  { id: "rows", label: "Rows" },
];

export type PageViewProps = {
  scope: Scope;
  hit: OmniboxHit;
  coverage?: CoverageSummary;
  tab: PageTab;
  onTabChange: (tab: PageTab) => void;
  onOpenUrl: (url: string) => void;
  onRefresh: () => void;
  renderTimeline?: (props: { scope: Scope; hit: OmniboxHit }) => ReactNode;
  renderTab?: (props: {
    scope: Scope;
    hit: OmniboxHit;
    tab: PageTab;
    onOpenUrl: (url: string) => void;
  }) => ReactNode;
};

export function PageView({
  scope,
  hit,
  coverage,
  tab,
  onTabChange,
  onOpenUrl,
  onRefresh,
  renderTimeline,
  renderTab,
}: PageViewProps) {
  const fetchState = useFetchNow(scope, hit.url);

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <aside className="flex w-56 shrink-0 flex-col border-r bg-panel">
        <div className="border-b px-3.5 py-2.5">
          <h2 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">Timeline</h2>
        </div>
        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-3">
          <button
            type="button"
            disabled={fetchState.isPending}
            onClick={() => void fetchState.fetchNow()}
            className="flex w-full items-center justify-center gap-1.5 rounded-[var(--control-radius)] border border-dashed border-input bg-background/60 px-2.5 py-2 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:pointer-events-none disabled:opacity-50"
          >
            <Plus className="size-3.5" aria-hidden="true" />
            {fetchState.isPending ? "Requesting…" : "Fetch now"}
          </button>

          {fetchState.requested && (
            <div role="status" className="space-y-1.5 rounded-[var(--control-radius)] border bg-background px-2.5 py-2 text-[11px]">
              <p className="text-success-foreground">Fetch requested.</p>
              <Button type="button" size="xs" variant="outline" onClick={onRefresh} className="w-full">
                <RefreshCw />
                Refresh
              </Button>
            </div>
          )}

          {fetchState.error && (
            <p role="alert" className="px-1 text-[11px] text-destructive-foreground select-text">
              {fetchState.error}
            </p>
          )}

          {renderTimeline ? (
            renderTimeline({ scope, hit })
          ) : (
            <div className="space-y-1.5 rounded-[var(--control-radius)] border bg-background px-2.5 py-2 text-xs">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <Clock className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <Timestamp value={hit.observedAt} short />
              </div>
              <p className="text-[11px] text-muted-foreground">
                <span className="uppercase">{hit.format}</span> · {count(hit.captures, "capture")}
              </p>
            </div>
          )}
        </div>
      </aside>

      <section className="flex min-w-0 flex-1 flex-col overflow-hidden">
        <div className="flex shrink-0 flex-col gap-2.5 border-b px-5 pt-4 pb-3">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0 space-y-1">
              <h1 className="text-base leading-snug font-semibold text-foreground wrap-anywhere select-text">
                {hit.title || hit.url}
              </h1>
              <p className="flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground">
                <span className="font-mono wrap-anywhere select-text">{hit.url}</span>
                <span aria-hidden="true">·</span>
                <span className="uppercase">{hit.format}</span>
                <span aria-hidden="true">·</span>
                <span>{count(hit.captures, "capture")}</span>
                <span aria-hidden="true">·</span>
                <Timestamp value={hit.observedAt} />
              </p>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label="Page actions"
              title="Page actions"
              disabled
            >
              <MoreHorizontal />
            </Button>
          </div>

          {coverage && coverage.uncertain && (
            <p role="status" className="flex items-center gap-1.5 text-xs text-warning-foreground">
              <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
              <span>{coverage.text}</span>
            </p>
          )}

          <div role="tablist" aria-label="Page views" className="inline-flex w-fit items-center gap-1 rounded-[var(--control-radius)] bg-muted p-0.5">
            {PAGE_TABS.map((item) => {
              const selected = tab === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => onTabChange(item.id)}
                  className={`rounded-[calc(var(--control-radius)-1px)] px-3 py-1 text-xs font-medium transition-colors ${
                    selected
                      ? "bg-panel text-foreground shadow-xs dark:bg-selected"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>

        <div role="tabpanel" className="flex min-h-0 flex-1 flex-col overflow-auto p-5">
          {renderTab ? (
            renderTab({ scope, hit, tab, onOpenUrl })
          ) : tab === "content" ? (
            <div className="space-y-3 text-sm">
              {hit.snippet ? (
                <p className="max-w-prose leading-relaxed text-foreground select-text">{hit.snippet}</p>
              ) : (
                <p className="text-xs text-muted-foreground">No content preview available yet.</p>
              )}
            </div>
          ) : tab === "links" ? (
            <p className="text-xs text-muted-foreground">Links for this page will appear here.</p>
          ) : (
            <p className="text-xs text-muted-foreground">Structured rows for this page will appear here.</p>
          )}
        </div>
      </section>
    </div>
  );
}
