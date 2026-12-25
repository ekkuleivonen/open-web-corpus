import type { ReactNode } from "react";
import { InspectorSection, PropertyList } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { useBrowserSandbox } from "@/features/peer/browser-sandbox";
import type { BrowserCheck } from "@/lib/control";

export function BrowserStatusSection({
  browser,
  generation,
}: {
  browser: BrowserCheck;
  generation: number;
}) {
  const { pending, error, setAllowed } = useBrowserSandbox(generation);

  const statusLabel = browser.clockProblem ? (
    <StateLabel tone="warning">{browser.clockProblem}</StateLabel>
  ) : browser.page ? (
    <StateLabel tone="success">{browser.allowNoSandbox ? "Complete (without sandbox)" : "Complete"}</StateLabel>
  ) : browser.sandboxBlocked && browser.allowNoSandbox ? (
    <StateLabel tone="info">Checking without sandbox…</StateLabel>
  ) : browser.sandboxBlocked ? (
    <StateLabel tone="warning">Sandbox blocked</StateLabel>
  ) : browser.problem ? (
    <StateLabel tone="warning">{browser.problem}</StateLabel>
  ) : (
    <StateLabel tone="info">Checking…</StateLabel>
  );

  const rows: [string, ReactNode][] = [["Status", <span className="font-sans">{statusLabel}</span>]];
  const label = browser.browser ?? browser.version;
  if (label) rows.push(["Browser", label]);
  if (browser.page && browser.problem) rows.push(["Clock", browser.problem]);
  if (!browser.page && browser.sandboxBlocked && browser.problem) {
    rows.push(["Problem", <span className="font-sans">{browser.problem}</span>]);
  }

  return (
    <InspectorSection title="Browser">
      <PropertyList rows={rows} />
      {browser.allowNoSandbox ? (
        <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(false)}>
          {pending ? "Updating…" : "Require sandbox"}
        </Button>
      ) : (
        browser.sandboxBlocked && (
          <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(true)}>
            {pending ? "Enabling…" : "Allow running without sandbox"}
          </Button>
        )
      )}
      {error && (
        <p role="alert" className="text-xs text-destructive-foreground select-text">
          {error}
        </p>
      )}
    </InspectorSection>
  );
}
