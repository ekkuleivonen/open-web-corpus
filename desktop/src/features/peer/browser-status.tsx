import type { ReactNode } from "react";
import { InspectorSection, PropertyList } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { useBrowserSandbox } from "@/features/peer/peer-lock";
import type { BrowserCheck } from "@/lib/control";

export function BrowserStatusSection({
  browser,
  generation,
}: {
  browser: BrowserCheck;
  generation: number;
}) {
  const { pending, error, setAllowed } = useBrowserSandbox(generation);

  const statusLabel = browser.lock ? (
    <StateLabel tone="warning">{browser.lock.title}</StateLabel>
  ) : browser.page ? (
    <StateLabel tone="success">{browser.allowNoSandbox ? "Complete (without sandbox)" : "Complete"}</StateLabel>
  ) : (
    <StateLabel tone="info">Checking…</StateLabel>
  );

  const rows: [string, ReactNode][] = [["Status", <span className="font-sans">{statusLabel}</span>]];
  const label = browser.browser ?? browser.version;
  if (label) rows.push(["Browser", label]);
  if (browser.page && browser.problem) rows.push(["Clock", browser.problem]);

  return (
    <InspectorSection title="Browser">
      <PropertyList rows={rows} />
      {browser.allowNoSandbox && (
        <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(false)}>
          {pending ? "Updating…" : "Require sandbox"}
        </Button>
      )}
      {error && (
        <p role="alert" className="text-xs text-destructive-foreground select-text">
          {error}
        </p>
      )}
    </InspectorSection>
  );
}
