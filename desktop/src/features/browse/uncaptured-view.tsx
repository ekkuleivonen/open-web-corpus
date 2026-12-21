import { AlertTriangle, Plus, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { OmniboxReply, Scope } from "@/lib/control";
import { useFetchNow } from "./fetch-now";
import { formatCoverage } from "./history";

export type UncapturedViewProps = {
  scope: Scope;
  url: string;
  reply: OmniboxReply | null;
  networkDetail: string | null;
  onRefresh: () => void;
};

export function UncapturedView({ scope, url, reply, networkDetail, onRefresh }: UncapturedViewProps) {
  const fetchState = useFetchNow(scope, url);
  const coverage = reply ? formatCoverage(reply) : null;

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <aside className="flex w-56 shrink-0 flex-col border-r bg-panel">
        <div className="border-b px-3.5 py-2.5">
          <h2 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">Timeline</h2>
        </div>
        <div className="flex flex-1 flex-col gap-3 overflow-auto p-3">
          <button
            type="button"
            disabled={fetchState.isPending}
            onClick={() => void fetchState.fetchNow()}
            className="flex w-full items-center justify-center gap-1.5 rounded-[var(--control-radius)] border border-dashed border-input bg-background/60 px-2.5 py-2 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:pointer-events-none disabled:opacity-50"
          >
            <Plus className="size-3.5" aria-hidden="true" />
            {fetchState.isPending ? "Requesting…" : "Fetch now"}
          </button>
          <p className="px-1 text-xs text-muted-foreground">No captures yet.</p>
        </div>
      </aside>

      <section className="flex min-w-0 flex-1 flex-col overflow-auto p-6">
        <div className="mx-auto my-auto flex w-full max-w-lg flex-col gap-4">
          <div className="space-y-1.5">
            <h1 className="font-mono text-sm font-medium text-foreground wrap-anywhere select-text">{url}</h1>
            <p className="text-sm text-muted-foreground">No captures of this URL in the network yet.</p>
          </div>

          {networkDetail && (
            <div
              role="alert"
              className="flex items-start gap-2 rounded-lg border border-warning/40 bg-panel px-3.5 py-2.5 text-xs text-warning-foreground select-text"
            >
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
              <span className="wrap-anywhere">{networkDetail}</span>
            </div>
          )}

          {coverage && (
            <p className={`text-xs ${coverage.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
              {coverage.text}
            </p>
          )}

          {fetchState.error && (
            <p role="alert" className="text-xs text-destructive-foreground select-text">
              {fetchState.error}
            </p>
          )}

          {fetchState.requested && (
            <p role="status" className="text-xs text-success-foreground">
              Fetch requested for this page. Refresh to check for the new capture.
            </p>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              disabled={fetchState.isPending}
              onClick={() => void fetchState.fetchNow()}
            >
              {fetchState.isPending ? "Requesting fetch…" : "Fetch this page"}
            </Button>
            {fetchState.requested && (
              <Button type="button" variant="outline" onClick={onRefresh}>
                <RefreshCw />
                Refresh
              </Button>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}
