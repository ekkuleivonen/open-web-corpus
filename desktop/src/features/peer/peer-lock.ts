import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { control, type BrowserCheck, type NetworkStatus, type PeerLock, type PeerStatus } from "@/lib/control";

export type PeerReadiness = "ready" | "starting" | "locked";

export function effectivePeerLock(peer: PeerStatus | null | undefined): PeerLock | null {
  if (!peer) return null;
  if (peer.lock) return peer.lock;
  if (peer.browser?.lock) return peer.browser.lock;
  if (peer.browser?.clockProblem) {
    return {
      reason: "wrongClock",
      title: "Wrong clock",
      advice: "Set the right time or time zone.",
      detail: peer.browser.clockProblem,
    };
  }
  if (peer.browser && !peer.browser.page && peer.browser.sandboxBlocked) {
    return {
      reason: "sandboxBlocked",
      title: "Browser sandbox blocked",
      advice: "Allow running without sandbox.",
      detail: null,
    };
  }
  return null;
}

export function peerReadiness(peer: PeerStatus | null | undefined): PeerReadiness {
  if (!peer) return "starting";
  if (effectivePeerLock(peer)) return "locked";
  if (peer.browser && !peer.browser.page && peer.browser.checkedAt === null) {
    return "starting";
  }
  return "ready";
}

function useOptionalQueryClient() {
  try {
    return useQueryClient();
  } catch {
    return undefined;
  }
}

function applyBrowserCheck(
  queryClient: ReturnType<typeof useOptionalQueryClient>,
  generation: number,
  next: BrowserCheck,
) {
  queryClient?.setQueryData<NetworkStatus>(["status", generation], (current) =>
    current?.peer
      ? {
          ...current,
          peer: {
            ...current.peer,
            browser: next,
            lock: current.peer.lock?.reason === "removedFromNetwork" ? current.peer.lock : (next.lock ?? null),
          },
        }
      : current,
  );
  void queryClient?.invalidateQueries({ queryKey: ["status"] });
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
      applyBrowserCheck(queryClient, generation, next);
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

export function useReinstallBrowser(generation: number) {
  const queryClient = useOptionalQueryClient();
  const [pending, setPending] = useState(false);
  const [errorState, setErrorState] = useState<{ generation: number; message: string } | null>(null);
  const error = errorState?.generation === generation ? errorState.message : null;

  async function reinstall() {
    if (pending) return;
    setPending(true);
    setErrorState(null);
    try {
      const next = await control.reinstallBrowser(generation);
      applyBrowserCheck(queryClient, generation, next);
    } catch (reason) {
      setErrorState({
        generation,
        message: reason instanceof Error ? reason.message : String(reason),
      });
    } finally {
      setPending(false);
    }
  }

  return { pending, error, reinstall };
}
