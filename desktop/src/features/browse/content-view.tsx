import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, ChevronRight, ExternalLink, Loader2 } from "lucide-react";
import { type MouseEvent, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { control, type Scope } from "@/lib/control";
import { count, formatNumber } from "@/lib/text";
import { prepareReadableHtml } from "./html-reader";
import {
  type TimelineCapture,
  documentContentSql,
  parseDocumentContent,
} from "./sql";

const JSON_PAGE_LIMIT = 100;
const CSV_PAGE_SIZE = 200;

export function documentContentQueryOptions(
  scope: Scope,
  site: string,
  captureId: string,
  refreshTick: number,
) {
  const sql = documentContentSql(site, captureId);
  return queryOptions({
    queryKey: ["browse", "document", scope.generation, scope.networkId, site, captureId, refreshTick],
    networkMode: "always",
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
    queryFn: ({ signal }) => control.sql(sql, signal, scope),
  });
}

export function parseDelimited(text: string, delimiter: "," | "\t"): string[][] {
  if (!text) return [];
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let inQuotes = false;
  let i = 0;

  while (i < text.length) {
    const ch = text[i];
    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i += 2;
        } else {
          inQuotes = false;
          i += 1;
        }
      } else {
        field += ch;
        i += 1;
      }
    } else if (ch === '"' && field.length === 0) {
      inQuotes = true;
      i += 1;
    } else if (ch === delimiter) {
      row.push(field);
      field = "";
      i += 1;
    } else if (ch === "\r" || ch === "\n") {
      row.push(field);
      rows.push(row);
      row = [];
      field = "";
      if (ch === "\r" && text[i + 1] === "\n") {
        i += 2;
      } else {
        i += 1;
      }
    } else {
      field += ch;
      i += 1;
    }
  }

  if (field.length > 0 || row.length > 0) {
    row.push(field);
    rows.push(row);
  }

  return rows;
}

type ExpansionControl = {
  mode: "default" | "expand" | "collapse";
  version: number;
};

type JsonNodeProps = {
  label?: string;
  value: unknown;
  depth: number;
  controlState: ExpansionControl;
};

function JsonNode({ label, value, depth, controlState }: JsonNodeProps) {
  const isArray = Array.isArray(value);
  const isObject = value !== null && typeof value === "object" && !isArray;
  const isBranch = isArray || isObject;

  const defaultOpen =
    controlState.mode === "expand"
      ? true
      : controlState.mode === "collapse"
        ? false
        : depth < 2;

  const [override, setOverride] = useState<{ version: number; open: boolean } | null>(null);
  const open = override && override.version === controlState.version ? override.open : defaultOpen;
  const [visibleCount, setVisibleCount] = useState(JSON_PAGE_LIMIT);

  if (!isBranch) {
    let rendered: string;
    let colour: string;
    if (typeof value === "string") {
      rendered = JSON.stringify(value);
      colour = "text-string";
    } else if (typeof value === "number") {
      rendered = String(value);
      colour = "text-number";
    } else if (typeof value === "boolean") {
      rendered = String(value);
      colour = "text-tag";
    } else {
      rendered = "null";
      colour = "text-muted-foreground italic";
    }
    return (
      <div className="flex items-baseline gap-1 py-0.5 pl-5 font-mono text-xs wrap-anywhere select-text">
        {label !== undefined && (
          <>
            <span className="text-attribute">{label}</span>
            <span className="text-muted-foreground">:</span>
          </>
        )}
        <span className={colour}>{rendered}</span>
      </div>
    );
  }

  const entries: [string, unknown][] = isArray
    ? value.map((item, index) => [String(index), item])
    : Object.entries(value as Record<string, unknown>);
  const openBrace = isArray ? "[" : "{";
  const closeBrace = isArray ? "]" : "}";
  const summary = entries.length === 0
    ? `${openBrace}${closeBrace}`
    : `${openBrace} ${count(entries.length, isArray ? "item" : "key")} ${closeBrace}`;
  const visibleEntries = entries.slice(0, visibleCount);
  const remaining = entries.length - visibleEntries.length;

  return (
    <div className="font-mono text-xs">
      <div className="flex items-center gap-1 py-0.5">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOverride({ version: controlState.version, open: !open })}
          className="inline-flex items-center gap-1 rounded px-0.5 text-left hover:bg-accent"
        >
          <ChevronRight className={`size-3.5 shrink-0 text-muted-foreground transition-transform ${open ? "rotate-90" : ""}`} />
          {label !== undefined && (
            <>
              <span className="text-attribute">{label}</span>
              <span className="text-muted-foreground">:</span>
            </>
          )}
          <span className="text-muted-foreground">{open ? openBrace : summary}</span>
        </button>
      </div>
      {open && (
        <div className="ml-3 border-l pl-2">
          {visibleEntries.map(([key, child]) => (
            <JsonNode
              key={key}
              label={isArray ? `[${key}]` : JSON.stringify(key)}
              value={child}
              depth={depth + 1}
              controlState={controlState}
            />
          ))}
          {remaining > 0 && (
            <div className="py-1 pl-5">
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={() => setVisibleCount((current) => current + JSON_PAGE_LIMIT)}
              >
                Show {formatNumber(Math.min(remaining, JSON_PAGE_LIMIT))} more ({formatNumber(remaining)} remaining)
              </Button>
            </div>
          )}
          <div className="pl-5 text-muted-foreground">{closeBrace}</div>
        </div>
      )}
    </div>
  );
}

export function JsonViewer({ text }: { text: string }) {
  const [controlState, setControlState] = useState<ExpansionControl>({ mode: "default", version: 0 });
  const parsed = useMemo(() => {
    try {
      return { ok: true as const, value: JSON.parse(text) as unknown };
    } catch (reason) {
      return {
        ok: false as const,
        error: reason instanceof Error ? reason.message : String(reason),
      };
    }
  }, [text]);

  if (!parsed.ok) {
    return (
      <div className="space-y-3">
        <p role="status" className="text-xs text-warning-foreground">
          Malformed JSON ({parsed.error}) — showing kept text.
        </p>
        <pre className="overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">
          {text}
        </pre>
      </div>
    );
  }

  return (
    <div className="space-y-3">
      <div className="flex items-center gap-2">
        <Button
          type="button"
          size="xs"
          variant="outline"
          onClick={() => setControlState((prev) => ({ mode: "expand", version: prev.version + 1 }))}
        >
          Expand all
        </Button>
        <Button
          type="button"
          size="xs"
          variant="outline"
          onClick={() => setControlState((prev) => ({ mode: "collapse", version: prev.version + 1 }))}
        >
          Collapse all
        </Button>
      </div>
      <div className="rounded-[var(--control-radius)] border bg-panel p-3">
        <JsonNode value={parsed.value} depth={0} controlState={controlState} />
      </div>
    </div>
  );
}

export function DelimitedGrid({ text, format }: { text: string; format: "csv" | "tsv" }) {
  const [page, setPage] = useState(0);
  const rows = useMemo(() => parseDelimited(text, format === "tsv" ? "\t" : ","), [text, format]);

  if (rows.length === 0) {
    return <p className="text-xs text-muted-foreground">Empty {format.toUpperCase()} document.</p>;
  }

  const columnCount = Math.max(1, ...rows.map((row) => row.length));
  const totalPages = Math.max(1, Math.ceil(rows.length / CSV_PAGE_SIZE));
  const currentPage = Math.min(page, totalPages - 1);
  const start = currentPage * CSV_PAGE_SIZE;
  const visibleRows = rows.slice(start, start + CSV_PAGE_SIZE);

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>
          Rows {formatNumber(start + 1)}–{formatNumber(start + visibleRows.length)} of {formatNumber(rows.length)} ·{" "}
          {count(columnCount, "column")}
        </span>
        {totalPages > 1 && (
          <div className="flex items-center gap-2">
            <Button
              type="button"
              size="xs"
              variant="outline"
              disabled={currentPage === 0}
              onClick={() => setPage((value) => Math.max(0, value - 1))}
            >
              Previous
            </Button>
            <Button
              type="button"
              size="xs"
              variant="outline"
              disabled={currentPage >= totalPages - 1}
              onClick={() => setPage((value) => Math.min(totalPages - 1, value + 1))}
            >
              Next
            </Button>
          </div>
        )}
      </div>

      <div className="overflow-auto rounded-[var(--control-radius)] border bg-panel">
        <table className="w-full border-collapse text-left font-mono text-xs">
          <thead>
            <tr className="border-b bg-table-header text-muted-foreground">
              <th scope="col" className="w-12 border-r px-2.5 py-1.5 font-medium">#</th>
              {Array.from({ length: columnCount }, (_, index) => (
                <th key={index} scope="col" className="border-r px-2.5 py-1.5 font-medium last:border-r-0">
                  col {index + 1}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((cells, rowOffset) => (
              <tr key={start + rowOffset} className="border-b last:border-b-0">
                <th scope="row" className="border-r bg-table-header/50 px-2.5 py-1.5 font-normal text-muted-foreground">
                  {start + rowOffset + 1}
                </th>
                {Array.from({ length: columnCount }, (_, colIndex) => (
                  <td
                    key={colIndex}
                    className="max-w-xs border-r px-2.5 py-1.5 align-top whitespace-pre-wrap wrap-anywhere select-text last:border-r-0"
                  >
                    {cells[colIndex] ?? ""}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function HtmlReaderView({
  text,
  baseUrl,
  onOpenUrl,
}: {
  text: string;
  baseUrl: string;
  onOpenUrl: (url: string) => void;
}) {
  const readableHtml = useMemo(() => prepareReadableHtml(text, baseUrl), [text, baseUrl]);

  function handleClick(event: MouseEvent<HTMLDivElement>) {
    const target = event.target as Element | null;
    const anchor = target?.closest?.("a");
    if (!anchor) return;
    event.preventDefault();
    const destination = anchor.getAttribute("data-owc-url") ?? anchor.getAttribute("href");
    if (destination && (destination.startsWith("http://") || destination.startsWith("https://"))) {
      onOpenUrl(destination);
    }
  }

  if (!readableHtml.trim() && text.trim()) {
    return (
      <pre className="overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">
        {text}
      </pre>
    );
  }

  return (
    <div
      className="owc-reader"
      onClick={handleClick}
      dangerouslySetInnerHTML={{ __html: readableHtml }}
    />
  );
}

function DocumentBody({
  scope,
  site,
  url,
  capture,
  onOpenUrl,
  refreshTick,
}: {
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture;
  onOpenUrl: (url: string) => void;
  refreshTick: number;
}) {
  const query = useQuery({
    ...documentContentQueryOptions(scope, site, capture.id, refreshTick),
    enabled: capture.hasBody,
  });

  if (!capture.hasBody) {
    return <p className="text-xs text-muted-foreground">No response body was kept for this capture.</p>;
  }

  if (query.isError) {
    const message = query.error instanceof Error ? query.error.message : String(query.error);
    return (
      <div role="alert" className="space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs">
        <p className="font-medium text-destructive-foreground">Could not load document content</p>
        <p className="font-mono text-muted-foreground wrap-anywhere select-text">{message}</p>
        <Button type="button" size="xs" variant="outline" onClick={() => void query.refetch()}>
          Try again
        </Button>
      </div>
    );
  }

  if (query.isPending) {
    return (
      <div role="status" className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
        <Loader2 className="size-4 animate-spin" aria-hidden="true" />
        <span>Loading content…</span>
      </div>
    );
  }

  const doc = parseDocumentContent(query.data.rows);

  return (
    <div className="space-y-3">
      {query.data.indexingUncertain && (
        <p role="status" className="flex items-center gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground">
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="wrap-anywhere">{query.data.coverage}</span>
        </p>
      )}

      {!doc ? (
        <p className="text-xs text-muted-foreground">
          {query.data.indexingUncertain
            ? "No indexed document yet. Check indexing before ruling out content."
            : "No document text was found for this capture."}
        </p>
      ) : (
        <>
          {doc.parseError && (
            <p role="status" className="flex items-center gap-1.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning-foreground">
              <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
              <span>Parser reported {doc.parseError}. Showing the kept document text.</span>
            </p>
          )}

          {capture.format === "html" || capture.format === "xml" ? (
            <HtmlReaderView text={doc.text} baseUrl={url} onOpenUrl={onOpenUrl} />
          ) : capture.format === "json" ? (
            <JsonViewer text={doc.text} />
          ) : capture.format === "csv" || capture.format === "tsv" ? (
            <DelimitedGrid text={doc.text} format={capture.format} />
          ) : (
            <div className="space-y-2">
              <p className="text-xs text-muted-foreground">
                Unparsed format{capture.mediaType ? ` (${capture.mediaType})` : ""} — showing kept text.
              </p>
              <pre className="overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">
                {doc.text}
              </pre>
            </div>
          )}
        </>
      )}
    </div>
  );
}

export type ContentViewProps = {
  scope: Scope;
  site: string;
  url: string;
  capture: TimelineCapture;
  onOpenUrl: (url: string) => void;
  refreshTick?: number;
};

export function ContentView({
  scope,
  site,
  url,
  capture,
  onOpenUrl,
  refreshTick = 0,
}: ContentViewProps) {
  const [expandedCaptureId, setExpandedCaptureId] = useState<string | null>(null);
  const showFlaggedBody = expandedCaptureId === capture.id;

  if (capture.change === "flagged") {
    const heading = capture.redirectUrl
      ? capture.httpStatus !== null
        ? `Redirect response (HTTP ${capture.httpStatus})`
        : "Redirect response"
      : capture.httpStatus === null
        ? "Fetch failed with no response"
        : `Flagged capture (HTTP ${capture.httpStatus})`;

    return (
      <div className="space-y-4">
        <div role="status" className="space-y-2.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 p-4 text-xs">
          <div className="flex items-center gap-2 font-medium text-warning-foreground">
            <AlertTriangle className="size-4 shrink-0" aria-hidden="true" />
            <span>{heading}</span>
          </div>

          {capture.flags.length > 0 && (
            <p className="text-foreground">
              Flags: <span className="font-mono">{capture.flags.join(", ")}</span>
            </p>
          )}

          {capture.responseTime !== null && (
            <p className="text-muted-foreground">
              Response time: {formatNumber(capture.responseTime)} ms
            </p>
          )}

          {capture.redirectUrl && (
            <div className="space-y-2 pt-1">
              <p className="font-mono text-foreground wrap-anywhere select-text">
                {capture.redirectUrl}
              </p>
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => onOpenUrl(capture.redirectUrl!)}
              >
                <ExternalLink />
                Open redirect target
              </Button>
            </div>
          )}

          {!capture.hasBody ? (
            <p className="text-muted-foreground">No response body was kept for this capture.</p>
          ) : (
            <div className="pt-1">
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={() => setExpandedCaptureId(showFlaggedBody ? null : capture.id)}
              >
                {showFlaggedBody ? "Hide kept response" : "View kept response"}
              </Button>
            </div>
          )}
        </div>

        {capture.hasBody && showFlaggedBody && (
          <DocumentBody
            scope={scope}
            site={site}
            url={url}
            capture={capture}
            onOpenUrl={onOpenUrl}
            refreshTick={refreshTick}
          />
        )}
      </div>
    );
  }

  return (
    <DocumentBody
      scope={scope}
      site={site}
      url={url}
      capture={capture}
      onOpenUrl={onOpenUrl}
      refreshTick={refreshTick}
    />
  );
}
