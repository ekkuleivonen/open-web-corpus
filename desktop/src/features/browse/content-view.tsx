import { queryOptions, useQuery } from "@tanstack/react-query";
import { AlertTriangle, ChevronRight, Download, ExternalLink, EyeOff } from "lucide-react";
import { type MouseEvent, useLayoutEffect, useMemo, useRef, useState } from "react";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { control, type Scope } from "@/lib/control";
import { toCsv } from "@/lib/csv";
import { exportCsv } from "@/lib/native";
import { count, formatNumber } from "@/lib/text";
import { formatHttpStatus, formatSqlCoverage } from "./history";
import { HIDDEN, type ReadPage, openingPlace, readPage } from "./html-reader";
import { csvSelection, jsonSelection, selectionKey } from "./selection";
import {
  type TimelineCapture,
  documentContentSql,
  parseDocumentContent,
} from "./sql";

const JSON_PAGE_LIMIT = 100;
const CSV_PAGE_SIZE = 200;
const MENUS_LEFT_IN_VIEW = 48;
const NUMERIC_CELL = /^-?(?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d+)?%?$/;

const FLAG_DISPLAY: Record<string, string> = {
  blocked: "Blocked",
  captcha: "Captcha",
  challenge: "Challenge",
  rate_limited: "Rate limited",
  login_wall: "Sign-in wall",
  paywall: "Paywall",
  empty_shell: "Empty shell",
  refused: "Refused",
  timeout: "Timed out",
  truncated: "Truncated",
  document_too_large: "Too large",
  transfer_limit: "Transfer limit",
  not_text: "Non-text",
  network_error: "Network error",
  http_error: "HTTP error",
};

function isNumericCell(value: string): boolean {
  const trimmed = value.trim();
  return trimmed.length > 0 && NUMERIC_CELL.test(trimmed);
}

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
    } else if (ch === '"' && field.length === 0 && delimiter === ",") {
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
  path: readonly (string | number)[];
  value: unknown;
  depth: number;
  controlState: ExpansionControl;
};

function JsonNode({ label, path, value, depth, controlState }: JsonNodeProps) {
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
      <div className="flex items-baseline rounded px-1 py-0.5 pl-5 font-mono text-xs wrap-anywhere select-text hover:bg-accent/50">
        {label !== undefined && (
          <span className="mr-1.5 shrink-0">
            <span className="text-attribute">{label}</span>
            <span className="text-muted-foreground">:</span>
          </span>
        )}
        <span className={colour} data-selection={selectionKey(jsonSelection(path, value))}>{rendered}</span>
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
    <div className="font-mono text-xs" data-json-branch={isArray ? "array" : "object"}>
      <div className="flex items-center rounded px-1 py-0.5 hover:bg-accent/50">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOverride({ version: controlState.version, open: !open })}
          className="inline-flex items-center text-left"
        >
          <ChevronRight
            className={`mr-1 size-3.5 shrink-0 text-muted-foreground transition-transform ${open ? "rotate-90" : ""}`}
          />
          {label !== undefined && (
            <span className="mr-1.5">
              <span className="text-attribute">{label}</span>
              <span className="text-muted-foreground">:</span>
            </span>
          )}
          <span className="text-muted-foreground">{open ? openBrace : summary}</span>
        </button>
      </div>
      {open && (
        <>
          <div className="ml-[11px] border-l border-border/70 pl-2" data-json-children="">
            {visibleEntries.map(([key, child]) => (
              <JsonNode
                key={key}
                label={isArray ? `[${key}]` : JSON.stringify(key)}
                path={[...path, isArray ? Number(key) : key]}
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
          </div>
          <div className="px-1 py-0.5 pl-5 text-muted-foreground" data-json-close="">
            {closeBrace}
          </div>
        </>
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
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-4">
        <p role="status" className="text-xs text-warning-foreground">
          Malformed JSON ({parsed.error}) — showing kept text.
        </p>
        <pre
          data-highlight="text"
          className="overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text"
        >
          {text}
        </pre>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 items-center gap-1.5 border-b px-4 py-1.5">
        <Button
          type="button"
          size="xs"
          variant="ghost"
          onClick={() => setControlState((prev) => ({ mode: "expand", version: prev.version + 1 }))}
        >
          Expand all
        </Button>
        <Button
          type="button"
          size="xs"
          variant="ghost"
          onClick={() => setControlState((prev) => ({ mode: "collapse", version: prev.version + 1 }))}
        >
          Collapse all
        </Button>
      </div>
      <div data-highlight="values" className="min-h-0 flex-1 overflow-auto p-4">
        <JsonNode path={[]} value={parsed.value} depth={0} controlState={controlState} />
      </div>
    </div>
  );
}

export function DelimitedGrid({ text, format }: { text: string; format: "csv" | "tsv" }) {
  const [page, setPage] = useState(0);
  const [firstRowHeader, setFirstRowHeader] = useState(false);
  const rows = useMemo(() => parseDelimited(text, format === "tsv" ? "\t" : ","), [text, format]);

  if (rows.length === 0) {
    return <p className="p-6 text-xs text-muted-foreground">Empty {format.toUpperCase()} document.</p>;
  }

  const columnCount = Math.max(1, ...rows.map((row) => row.length));
  const useHeader = firstRowHeader && rows.length > 1;
  const headerLabels = useHeader
    ? Array.from({ length: columnCount }, (_, index) => rows[0][index] || `col ${index + 1}`)
    : Array.from({ length: columnCount }, (_, index) => `col ${index + 1}`);
  const dataRows = useHeader ? rows.slice(1) : rows;
  const totalPages = Math.max(1, Math.ceil(dataRows.length / CSV_PAGE_SIZE));
  const currentPage = Math.min(page, totalPages - 1);
  const start = currentPage * CSV_PAGE_SIZE;
  const visibleRows = dataRows.slice(start, start + CSV_PAGE_SIZE);

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-1.5 text-xs text-muted-foreground">
        <span>
          Rows {formatNumber(start + 1)}–{formatNumber(start + visibleRows.length)} of {formatNumber(dataRows.length)} ·{" "}
          {count(columnCount, "column")}
        </span>
        <div className="flex flex-wrap items-center gap-2">
          {rows.length > 1 && (
            <label className="inline-flex items-center gap-1.5 text-xs text-foreground">
              <input
                type="checkbox"
                checked={firstRowHeader}
                onChange={(event) => {
                  setFirstRowHeader(event.target.checked);
                  setPage(0);
                }}
              />
              First row as header
            </label>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() =>
              void exportCsv(
                `owc-document.${format}`,
                useHeader ? toCsv(headerLabels, dataRows) : toCsv(rows[0] ?? [], rows.slice(1)),
              )
            }
          >
            <Download />
            Export CSV
          </Button>
          {totalPages > 1 && (
            <div className="flex items-center gap-1.5">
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
      </div>

      <div data-highlight="values" className="min-h-0 flex-1 overflow-auto">
        <table className="w-max min-w-full border-separate border-spacing-0 text-left font-mono text-xs">
          <thead className="sticky top-0 z-10 bg-panel">
            <tr>
              <th
                scope="col"
                className="h-7 w-12 border-r border-b px-2.5 text-right font-sans text-[11px] font-medium whitespace-nowrap text-muted-foreground"
              >
                #
              </th>
              {headerLabels.map((label, index) => (
                <th
                  key={index}
                  scope="col"
                  className="h-7 min-w-[6rem] max-w-[32rem] border-r border-b px-3 font-sans text-[11px] font-medium whitespace-nowrap text-muted-foreground"
                >
                  {label}
                </th>
              ))}
              <th aria-hidden="true" className="border-b" />
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((cells, rowOffset) => (
              <tr key={start + rowOffset} className="hover:bg-foreground/4">
                <th
                  scope="row"
                  className="w-12 border-r border-b bg-panel/60 px-2.5 py-1.5 text-right font-normal text-muted-foreground tabular-nums"
                >
                  {start + rowOffset + 1}
                </th>
                {Array.from({ length: columnCount }, (_, colIndex) => {
                  const value = cells[colIndex] ?? "";
                  const numeric = isNumericCell(value);
                  return (
                    <td
                      key={colIndex}
                      data-selection={selectionKey(
                        csvSelection(start + rowOffset + (useHeader ? 1 : 0), colIndex, value),
                      )}
                      className={`max-w-[32rem] border-r border-b px-3 py-1.5 align-top whitespace-nowrap select-text ${
                        numeric ? "text-right tabular-nums" : ""
                      }`}
                    >
                      {value}
                    </td>
                  );
                })}
                <td aria-hidden="true" className="border-b" />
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
  onOpenUrl: (url: string, newResearch?: boolean) => void;
}) {
  const page = useMemo(() => readPage(text, baseUrl), [text, baseUrl]);
  const [revealed, setRevealed] = useState<ReadPage | null>(null);
  const showsHidden = revealed === page;
  const reader = useRef<HTMLDivElement>(null);
  const held = useRef<{ element: Element; top: number } | null>(null);
  useLayoutEffect(() => {
    const root = reader.current;
    if (!root) return;
    root.replaceChildren(...page.nodes);
    const scroller = root.parentElement!;
    scroller.scrollTop = 0;
    const place = openingPlace(root);
    const above = place ? place.getBoundingClientRect().top - scroller.getBoundingClientRect().top : 0;
    if (above > scroller.clientHeight / 3) scroller.scrollTop = above - MENUS_LEFT_IN_VIEW;
  }, [page]);
  useLayoutEffect(() => {
    if (!held.current) return;
    const { element, top } = held.current;
    held.current = null;
    reader.current!.parentElement!.scrollTop += element.getBoundingClientRect().top - top;
  }, [showsHidden]);

  function toggleHidden() {
    const root = reader.current!;
    const area = root.parentElement!.getBoundingClientRect();
    let element = document.elementFromPoint?.(area.left + area.width / 2, area.top + MENUS_LEFT_IN_VIEW) ?? null;
    while (element?.closest(HIDDEN)) element = element.closest(HIDDEN)!.parentElement;
    if (element && root.contains(element)) held.current = { element, top: element.getBoundingClientRect().top };
    setRevealed(showsHidden ? null : page);
  }

  function handleClick(event: MouseEvent<HTMLDivElement>) {
    const target = event.target as Element | null;
    const anchor = target?.closest?.("a");
    if (!anchor) return;
    event.preventDefault();
    const destination = anchor.getAttribute("data-owc-url") ?? anchor.getAttribute("href");
    if (destination && (destination.startsWith("http://") || destination.startsWith("https://"))) {
      onOpenUrl(destination, event.metaKey || event.ctrlKey);
    }
  }

  if (page.nodes.every((node) => !("tagName" in node) && !node.textContent?.trim()) && text.trim()) {
    return (
      <div className="min-h-0 flex-1 overflow-auto p-6">
        <pre
          data-highlight="text"
          className="mx-auto max-w-[68ch] overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text"
        >
          {text}
        </pre>
      </div>
    );
  }

  return (
    <>
      {(page.hidden > 0 || page.embedded > 0) && (
        <div className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-b px-4 py-1.5 text-xs text-muted-foreground">
          {page.hidden > 0 && (
            <span className="flex items-center gap-1.5">
              <EyeOff className="size-3.5 shrink-0" aria-hidden="true" />
              The page marks {count(page.hidden, "piece")} of text as hidden.
              <Button type="button" size="xs" variant="outline" aria-pressed={showsHidden} onClick={toggleHidden}>
                {showsHidden ? "Hide" : "Show"}
              </Button>
            </span>
          )}
          {page.embedded > 0 && <span>{count(page.embedded, "component")} with more text can only be read in Rows.</span>}
        </div>
      )}
      <div className="min-h-0 flex-1 overflow-auto px-6 py-6">
        <div
          ref={reader}
          data-owc-revealed={showsHidden ? "" : undefined}
          lang={page.lang || undefined}
          dir={page.dir || "ltr"}
          className="owc-reader"
          data-highlight="text"
          onClick={handleClick}
        />
      </div>
    </>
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
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  refreshTick: number;
}) {
  const query = useQuery({
    ...documentContentQueryOptions(scope, site, capture.id, refreshTick),
    enabled: capture.hasBody,
  });

  if (!capture.hasBody) {
    return <p className="p-6 text-xs text-muted-foreground">No response body was kept for this capture.</p>;
  }

  if (query.isError) {
    const message = query.error instanceof Error ? query.error.message : String(query.error);
    return (
      <div className="p-6">
        <div role="alert" className="max-w-xl space-y-2.5 rounded-[var(--control-radius)] border border-destructive/40 bg-panel p-4 text-xs">
          <p className="font-medium text-destructive-foreground">Could not load document content</p>
          <p className="font-mono text-muted-foreground wrap-anywhere select-text">{message}</p>
          <Button type="button" size="xs" variant="outline" onClick={() => void query.refetch()}>
            Try again
          </Button>
        </div>
      </div>
    );
  }

  if (query.isPending) {
    return (
      <div role="status" className="flex items-center gap-2 p-6 text-xs text-muted-foreground">
        <LoadingTiles />
        <span>Loading content…</span>
      </div>
    );
  }

  const doc = parseDocumentContent(query.data.rows);
  const coverage = formatSqlCoverage([query.data]);

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {coverage && coverage.uncertain && (
        <p
          role="status"
          className="flex shrink-0 items-center gap-1.5 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
        >
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="wrap-anywhere">{coverage.text}</span>
        </p>
      )}

      {!doc ? (
        <p className="p-6 text-xs text-muted-foreground">
          {query.data.indexingUncertain
            ? "No indexed document yet. Check indexing before ruling out content."
            : "No document text was found for this capture."}
        </p>
      ) : (
        <>
          {doc.parseError && (
            <p
              role="status"
              className="flex shrink-0 items-center gap-1.5 border-b bg-warning/10 px-4 py-1.5 text-xs text-warning-foreground"
            >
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
            <div className="min-h-0 flex-1 space-y-2 overflow-auto p-6">
              <p className="text-xs text-muted-foreground">
                Unparsed format{capture.mediaType ? ` (${capture.mediaType})` : ""} — showing kept text.
              </p>
              <pre
                data-highlight="text"
                className="overflow-x-auto rounded-[var(--control-radius)] border bg-panel p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap wrap-anywhere select-text"
              >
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
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  refreshTick?: number;
};

function flaggedHeading(capture: TimelineCapture): string {
  if (capture.redirectUrl) {
    return capture.httpStatus !== null ? `${capture.httpStatus} Redirect` : "Redirect";
  }
  if (capture.httpStatus === null) {
    return "No response";
  }
  return formatHttpStatus(capture.httpStatus);
}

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
    const heading = flaggedHeading(capture);

    return (
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="shrink-0 p-6">
          <div
            role="status"
            className="flex w-full max-w-xl items-start gap-2.5 rounded-[var(--control-radius)] border border-warning/40 bg-warning/10 p-4 text-xs"
          >
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warning-foreground" aria-hidden="true" />
            <div className="min-w-0 flex-1 space-y-2">
              <div className="space-y-0.5">
                <p className="font-semibold text-warning-foreground">{heading}</p>
                {!capture.hasBody && (
                  <p className="text-muted-foreground">No response body was kept for this capture.</p>
                )}
              </div>

              {capture.flags.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  {capture.flags.map((flag) => (
                    <span
                      key={flag}
                      title={flag}
                      className="rounded border border-warning/35 bg-background/70 px-1.5 py-0.5 text-[11px] font-medium text-foreground"
                    >
                      {FLAG_DISPLAY[flag] ?? flag}
                    </span>
                  ))}
                </div>
              )}

              {capture.redirectUrl && (
                <div className="space-y-2 pt-0.5">
                  <p className="font-mono text-foreground wrap-anywhere select-text">
                    {capture.redirectUrl}
                  </p>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={(event) => onOpenUrl(capture.redirectUrl!, event.metaKey || event.ctrlKey)}
                  >
                    <ExternalLink />
                    Open redirect target
                  </Button>
                </div>
              )}

              {capture.responseTime !== null && (
                <p className="text-muted-foreground">
                  Response time: {formatNumber(capture.responseTime)} ms
                </p>
              )}

              {capture.hasBody && (
                <div className="pt-0.5">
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
          </div>
        </div>

        {capture.hasBody && showFlaggedBody && (
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden border-t">
            <DocumentBody
              scope={scope}
              site={site}
              url={url}
              capture={capture}
              onOpenUrl={onOpenUrl}
              refreshTick={refreshTick}
            />
          </div>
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
