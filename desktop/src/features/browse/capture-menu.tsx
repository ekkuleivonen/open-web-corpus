import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Check, Code2, Copy, Info, Loader2, MoreHorizontal } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { Scope } from "@/lib/control";
import { formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { type TimelineCapture, parseDocumentContent } from "./sql";

export type CaptureMenuProps = {
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture | null;
  refreshTick: number;
};

type MenuDialog = "source" | "details" | null;

function SourceDialog({
  open,
  onOpenChange,
  scope,
  site,
  url,
  capture,
  refreshTick,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture;
  refreshTick: number;
}) {
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const query = useQuery({
    ...documentContentQueryOptions(scope, site, capture.id, refreshTick),
    enabled: open && capture.hasBody,
  });
  const doc = query.isSuccess ? parseDocumentContent(query.data.rows) : null;

  async function handleCopy() {
    if (!doc) return;
    try {
      await navigator.clipboard.writeText(doc.text);
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) setCopyState("idle");
        onOpenChange(next);
      }}
    >
      <DialogContent className="sm:max-w-3xl">
        <DialogHeader>
          <div className="flex items-start justify-between gap-3 pr-6">
            <div className="min-w-0 space-y-1">
              <DialogTitle className="pr-0">Original source</DialogTitle>
              <DialogDescription className="font-mono wrap-anywhere">
                {url} · {capture.format.toUpperCase()}
              </DialogDescription>
            </div>
            <Button
              type="button"
              size="xs"
              variant="outline"
              disabled={!doc}
              onClick={() => void handleCopy()}
            >
              {copyState === "copied" ? <Check /> : <Copy />}
              {copyState === "copied" ? "Copied" : copyState === "failed" ? "Copy failed" : "Copy"}
            </Button>
          </div>
        </DialogHeader>

        {!capture.hasBody ? (
          <p className="text-xs text-muted-foreground">No response body was kept for this capture.</p>
        ) : query.isError ? (
          <div role="alert" className="space-y-2 text-xs">
            <p className="font-medium text-destructive-foreground">Could not load original source</p>
            <p className="font-mono text-muted-foreground wrap-anywhere select-text">
              {query.error instanceof Error ? query.error.message : String(query.error)}
            </p>
            <Button type="button" size="xs" variant="outline" onClick={() => void query.refetch()}>
              Try again
            </Button>
          </div>
        ) : query.isPending ? (
          <div role="status" className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
            <Loader2 className="size-4 animate-spin" aria-hidden="true" />
            <span>Loading source…</span>
          </div>
        ) : (
          <div className="space-y-2">
            {query.data.indexingUncertain && (
              <p role="status" className="flex items-center gap-1.5 text-xs text-warning-foreground">
                <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
                <span>{query.data.coverage}</span>
              </p>
            )}
            {!doc ? (
              <p className="text-xs text-muted-foreground">No document text was found for this capture.</p>
            ) : (
              <pre className="max-h-[60vh] overflow-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">
                {doc.text}
              </pre>
            )}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}

function DetailsDialog({
  open,
  onOpenChange,
  scope,
  site,
  url,
  capture,
  refreshTick,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture;
  refreshTick: number;
}) {
  const query = useQuery({
    ...documentContentQueryOptions(scope, site, capture.id, refreshTick),
    enabled: open && capture.hasBody,
  });
  const doc = query.isSuccess ? parseDocumentContent(query.data.rows) : null;
  const parseError = !capture.hasBody
    ? "Not applicable"
    : query.isPending
      ? "Loading…"
      : query.isError
        ? "Unavailable"
        : doc?.parseError ?? "None";

  const rows: [string, ReactNode][] = [
    ["URL", url],
    ["Requested URL", capture.requestedUrl ?? "Same as URL"],
    ["Observed", <Timestamp value={capture.observedAt} exact />],
    ["HTTP status", capture.httpStatus === null ? "No response" : String(capture.httpStatus)],
    ["Format", capture.format],
    ["Media type", capture.mediaType ?? "Not recorded"],
    ["Response time", capture.responseTime === null ? "Not recorded" : `${formatNumber(capture.responseTime)} ms`],
    ["Bytes", capture.byteLength === null ? "Not recorded" : `${formatNumber(capture.byteLength)} B`],
    ["SHA-256", capture.contentSha256 ?? "Not recorded"],
    ["Redirect", capture.redirectUrl ?? "None"],
    ["Flags", capture.flags.length > 0 ? capture.flags.join(", ") : "None"],
    ["Parse error", parseError],
    ["Capture ID", capture.id],
    ["Fetcher peer", capture.peer || "Not recorded"],
    ["Fetcher fleet", capture.fleetId || "Not recorded"],
  ];

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Capture details</DialogTitle>
          <DialogDescription>Recorded metadata from the indexed captures table.</DialogDescription>
        </DialogHeader>
        <dl className="grid grid-cols-[fit-content(42%)_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-xs">
          {rows.map(([label, value]) => (
            <div key={label} className="contents">
              <dt className="wrap-anywhere text-muted-foreground">{label}</dt>
              <dd className="min-w-0 font-mono wrap-anywhere whitespace-pre-line select-text">{value}</dd>
            </div>
          ))}
        </dl>
      </DialogContent>
    </Dialog>
  );
}

export function CaptureMenu({ scope, site, url, capture, refreshTick }: CaptureMenuProps) {
  const [dialog, setDialog] = useState<MenuDialog>(null);

  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Page actions"
            title="Page actions"
            disabled={!capture}
          >
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => setDialog("source")}>
            <Code2 />
            Original source
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => setDialog("details")}>
            <Info />
            Capture details
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      {capture && (
        <>
          <SourceDialog
            open={dialog === "source"}
            onOpenChange={(open) => setDialog(open ? "source" : null)}
            scope={scope}
            site={site}
            url={url}
            capture={capture}
            refreshTick={refreshTick}
          />
          <DetailsDialog
            open={dialog === "details"}
            onOpenChange={(open) => setDialog(open ? "details" : null)}
            scope={scope}
            site={site}
            url={url}
            capture={capture}
            refreshTick={refreshTick}
          />
        </>
      )}
    </>
  );
}
