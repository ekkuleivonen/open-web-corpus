import type { UseQueryResult } from "@tanstack/react-query";
import { useOptionalResearch } from "@/app/research";
import { InspectorSection } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import { Input } from "@/components/ui/input";
import { parseFlags } from "@/features/browse/sql";
import type { Value } from "@/lib/control";
import { type CaptureFilters, shortUrl } from "./captures";

const flagLabels: Record<string, string> = {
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
};

type Props = {
  pattern: string;
  filters: CaptureFilters;
  filter: (filters: CaptureFilters) => void;
  captures: UseQueryResult<{ value: Value[][] }>;
};

export function CaptureList({ pattern, filters, filter, captures }: Props) {
  const research = useOptionalResearch();
  const rows = captures.data?.value;
  return (
    <InspectorSection>
      <Input
        type="search"
        aria-label="Filter URLs"
        placeholder="Filter URLs…"
        value={filters.url}
        onChange={(event) => filter({ ...filters, url: event.target.value })}
        className="h-7 text-xs"
      />
      {captures.isPending && <p className="text-xs text-muted-foreground">Reading captures…</p>}
      {rows?.length === 0 && (
        <p className="text-xs text-muted-foreground">{filters.url.trim() || filters.flagged ? "No matching captures." : "No captures to show."}</p>
      )}
      {!!rows?.length && <ul aria-label="Latest captures">
        {rows.map(([time, url, status, flags], i) => {
          const why = parseFlags(flags).map((flag) => flag === "http_error" && status !== null ? `HTTP ${status}` : flagLabels[flag] ?? flag);
          return (
            <li key={i}>
              <button
                type="button"
                title={String(url)}
                disabled={!research}
                onClick={(event) => research?.openBrowse(String(url), { autoFetch: false, newResearch: event.metaKey || event.ctrlKey })}
                className="group flex w-full items-baseline gap-2 rounded-sm py-1 text-left text-xs outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <span dir="rtl" className="min-w-0 flex-1 truncate text-left font-mono text-[11px] group-enabled:group-hover:underline"><bdi dir="ltr">{shortUrl(String(url), pattern)}</bdi></span>
                {why.length > 0 && <span className="shrink-0 text-[11px] text-destructive-foreground">{why.join(", ")}</span>}
                <span className="shrink-0 text-muted-foreground"><Timestamp value={String(time)} exact short /></span>
              </button>
            </li>
          );
        })}
      </ul>}
    </InspectorSection>
  );
}
