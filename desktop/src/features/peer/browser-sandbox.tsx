import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle } from "lucide-react";
import { useState } from "react";
import { StateDot } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { control, type BrowserCheck, type NetworkStatus } from "@/lib/control";

export function isBrowserSandboxBlocked(browser: BrowserCheck | null | undefined): boolean {
  return Boolean(browser && !browser.page && browser.sandboxBlocked);
}

function useOptionalQueryClient() {
  try {
    return useQueryClient();
  } catch {
    return undefined;
  }
}

export function useBrowserSandbox(generation: number) {
  const queryClient = useOptionalQueryClient();
  const [pending, setPending] = useState(false);
  const [errorState, setErrorState] = useState<{ generation: number; message: string } | null>(null);
  const error = errorState?.generation === generation ? errorState.message : null;

  async function setAllowed(allowNoSandbox: boolean) {
    if (pending) return;
    setPending(true);
    setErrorState(null);
    try {
      const next = await control.setBrowserSandbox(allowNoSandbox, generation);
      queryClient?.setQueryData<NetworkStatus>(["status", generation], (current) =>
        current?.peer ? { ...current, peer: { ...current.peer, browser: next } } : current,
      );
      void queryClient?.invalidateQueries({ queryKey: ["status"] });
    } catch (reason) {
      setErrorState({
        generation,
        message: reason instanceof Error ? reason.message : String(reason),
      });
    } finally {
      setPending(false);
    }
  }

  return { pending, error, setAllowed };
}

export function BrowserSandboxBanner({
  browser,
  generation,
  variant = "bar",
}: {
  browser: BrowserCheck | null | undefined;
  generation: number;
  variant?: "bar" | "card";
}) {
  const { pending, error, setAllowed } = useBrowserSandbox(generation);
  if (!isBrowserSandboxBlocked(browser)) return null;

  if (browser?.allowNoSandbox) {
    if (variant === "card") {
      return (
        <div
          role="status"
          className="flex items-center gap-2 rounded-lg border bg-muted/30 p-3 text-xs text-muted-foreground"
        >
          <StateDot tone="info" />
          <span>Running without sandbox is enabled. Checking the peer’s browser…</span>
        </div>
      );
    }
    return (
      <div
        role="status"
        className="flex shrink-0 flex-wrap items-center gap-2 border-b bg-muted/40 px-4 py-1.5 text-xs text-muted-foreground"
      >
        <StateDot tone="info" />
        <span>Running without sandbox is enabled. Checking the peer’s browser…</span>
      </div>
    );
  }

  if (variant === "card") {
    return (
      <div role="alert" className="space-y-2 rounded-lg border border-warning/35 bg-warning/10 p-3 text-xs">
        <div className="flex items-start gap-2 text-warning-foreground">
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
          <p>
            This peer’s browser sandbox was blocked by its operating system, so it cannot crawl or answer SQL yet.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(true)}>
            {pending ? "Enabling…" : "Allow running without sandbox"}
          </Button>
          {error && <p className="text-destructive-foreground select-text">{error}</p>}
        </div>
      </div>
    );
  }

  return (
    <div
      role="alert"
      className="flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1.5 border-b bg-warning/10 px-4 py-1.5 text-xs"
    >
      <div className="flex min-w-0 items-center gap-2 text-warning-foreground">
        <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
        <span>
          This peer’s browser sandbox was blocked by its operating system, so it cannot crawl or answer SQL yet.
        </span>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        {error && <span className="text-destructive-foreground select-text">{error}</span>}
        <Button size="xs" variant="outline" disabled={pending} onClick={() => void setAllowed(true)}>
          {pending ? "Enabling…" : "Allow running without sandbox"}
        </Button>
      </div>
    </div>
  );
}
