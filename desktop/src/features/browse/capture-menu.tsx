import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Check, Code2, Copy, Info, MoreHorizontal } from "lucide-react";
import { type ReactNode, useState } from "react";
import { PropertyList } from "@/components/layout/screen";
import { LoadingTiles } from "@/components/loading-progress";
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
import { copyText } from "@/lib/native";
import { formatNumber } from "@/lib/text";
import { documentContentQueryOptions } from "./content-view";
import { formatHttpStatus, formatSqlCoverage } from "./history";
import { type TimelineCapture, parseDocumentContent } from "./sql";

export type CaptureMenuProps = {
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture | null;
  refreshTick: number;
};

type MenuDialog = "source" | "details" | null;

const BYTE_UNITS = ["B", "KiB", "MiB", "GiB", "TiB"] as const;

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${formatNumber(bytes)} B`;
  const scale = Math.min(BYTE_UNITS.length - 1, Math.floor(Math.log2(bytes) / 10));
  return `${(bytes / 1024 ** scale).toFixed(1)} ${BYTE_UNITS[scale]}`;
}

function Muted({ children }: { children: ReactNode }) {
  return <span className="font-sans text-muted-foreground">{children}</span>;
}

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
  const coverage = query.isSuccess ? formatSqlCoverage([query.data]) : null;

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
      <DialogContent className="sm:max-w-3xl" onOpenAutoFocus={(event) => event.preventDefault()}>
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
            <LoadingTiles />
            <span>Loading source…</span>
          </div>
        ) : (
          <div className="space-y-2">
            {coverage && coverage.uncertain && (
              <p role="status" className="flex items-center gap-1.5 text-xs text-warning-foreground">
                <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
                <span>{coverage.text}</span>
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

function CopyableValue({ value, label }: { value: string; label: string }) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      <span className="min-w-0 break-all">{value}</span>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={`Copy ${label}`}
        title={`Copy ${label}`}
        onClick={() => copyText(value)}
        className="size-5 shrink-0 text-muted-foreground hover:text-foreground"
      >
        <Copy className="size-3" />
      </Button>
    </span>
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
  const dash = <Muted>—</Muted>;

  const parseError: ReactNode = !capture.hasBody
    ? dash
    : query.isPending
      ? <Muted>Loading…</Muted>
      : query.isError
        ? <Muted>Unavailable</Muted>
        : doc?.parseError ?? dash;

  const requestedUrl: ReactNode =
    !capture.requestedUrl || capture.requestedUrl === url
      ? <Muted>Same as URL</Muted>
      : capture.requestedUrl;

  const requestRows: [string, ReactNode][] = [
    ["URL", url],
    ["Requested URL", requestedUrl],
    ["Observed", <Timestamp value={capture.observedAt} exact />],
  ];

  const responseRows: [string, ReactNode][] = [
    ["HTTP status", capture.httpStatus === null ? "No response" : formatHttpStatus(capture.httpStatus)],
    ["Format", capture.format],
    ["Media type", capture.mediaType ?? dash],
    ["Response time", capture.responseTime === null ? dash : `${formatNumber(capture.responseTime)} ms`],
    ["Size", capture.byteLength === null ? dash : formatBytes(capture.byteLength)],
    ["SHA-256", capture.contentSha256 ? <CopyableValue value={capture.contentSha256} label="SHA-256" /> : dash],
    ["Redirect", capture.redirectUrl ?? dash],
    ["Flags", capture.flags.length > 0 ? capture.flags.join(", ") : dash],
    ["Parse error", parseError],
  ];

  const provenanceRows: [string, ReactNode][] = [
    ["Capture ID", <CopyableValue value={capture.id} label="Capture ID" />],
    ["Fetcher peer", capture.peer ? <CopyableValue value={capture.peer} label="Fetcher peer" /> : dash],
    ["Fetcher fleet", capture.fleetId ? <CopyableValue value={capture.fleetId} label="Fetcher fleet" /> : dash],
  ];

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl" onOpenAutoFocus={(event) => event.preventDefault()}>
        <DialogHeader>
          <DialogTitle>Capture details</DialogTitle>
          <DialogDescription>Recorded metadata from the indexed captures table.</DialogDescription>
        </DialogHeader>
        <div className="space-y-4 [&_dl]:grid-cols-[7.5rem_minmax(0,1fr)]">
          <section className="space-y-2">
            <h3 className="text-[11px] font-medium text-muted-foreground">Request</h3>
            <PropertyList rows={requestRows} />
          </section>
          <section className="space-y-2 border-t pt-3">
            <h3 className="text-[11px] font-medium text-muted-foreground">Response</h3>
            <PropertyList rows={responseRows} />
          </section>
          <section className="space-y-2 border-t pt-3">
            <h3 className="text-[11px] font-medium text-muted-foreground">Provenance</h3>
            <PropertyList rows={provenanceRows} />
          </section>
        </div>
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
            aria-label="Capture actions"
            title="Capture actions"
            disabled={!capture}
          >
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => copyText(url)}>
            <Copy />
            Copy URL
          </DropdownMenuItem>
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
