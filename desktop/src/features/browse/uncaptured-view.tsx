import { AlertTriangle, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { OmniboxReply, Scope } from "@/lib/control";
import { useFetchNow } from "./fetch-now";
import { formatCoverage } from "./history";

export type UncapturedViewProps = {
  scope: Scope;
  url: string;
  reply: OmniboxReply | null;
  networkDetail: string | null;
  fetchRequested?: boolean;
  onFetch?: () => void;
  onRefresh: () => void;
};

export function UncapturedView({
  scope,
  url,
  reply,
  networkDetail,
  fetchRequested = false,
  onFetch,
  onRefresh,
}: UncapturedViewProps) {
  const fetchState = useFetchNow(scope, url);
  const coverage = reply ? formatCoverage(reply) : null;
  const holderError = Boolean(networkDetail);
  const requested = fetchRequested || fetchState.requested;

  return (
    <section className="flex min-h-0 flex-1 flex-col items-center justify-center overflow-auto p-6">
      <div className="flex w-full max-w-md flex-col gap-3.5">
        <div className="space-y-1">
          <h1 className="text-sm font-semibold text-foreground">
            {holderError
              ? "Could not check whether this URL is captured"
              : fetchRequested
                ? "Still waiting for a capture"
                : "No captures found for this URL"}
          </h1>
          <p className="font-mono text-xs text-muted-foreground wrap-anywhere select-text">{url}</p>
        </div>

        {networkDetail && (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground select-text"
          >
            <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
            <span className="wrap-anywhere">{networkDetail}</span>
          </div>
        )}

        {coverage && (
          <p className={`text-xs ${coverage.uncertain ? "text-warning-foreground" : "text-muted-foreground"}`}>
            Index coverage: {coverage.text}
          </p>
        )}

        {fetchState.error && (
          <p role="alert" className="text-xs text-destructive-foreground select-text">
            {fetchState.error}
          </p>
        )}

        {requested && (
          <p role="status" className="text-xs text-success-foreground">
            Capture requested for this page. Refresh to check for the new capture.
          </p>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-0.5">
          {holderError && (
            <Button type="button" size="sm" variant="outline" onClick={onRefresh}>
              Try again
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            disabled={fetchState.isPending}
            onClick={() => {
              if (onFetch) {
                onFetch();
              } else {
                void fetchState.fetchNow();
              }
            }}
          >
            {fetchState.isPending ? "Requesting capture…" : fetchRequested ? "Capture again" : "Capture this page"}
          </Button>
          {requested && !holderError && (
            <Button type="button" size="sm" variant="outline" onClick={onRefresh}>
              <RefreshCw />
              Refresh
            </Button>
          )}
        </div>
      </div>
    </section>
  );
}
