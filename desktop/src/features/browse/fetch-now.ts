import { useEffect, useRef, useState } from "react";
import { control, type OmniboxHit, type OmniboxReply, type Scope } from "@/lib/control";
import { isMissingHolderError } from "@/features/browse/history";

export type FetchNowStatus = "idle" | "pending" | "requested" | "error";

export type FetchNowState = {
  status: FetchNowStatus;
  error: string | null;
  isPending: boolean;
  requested: boolean;
  fetchNow: () => Promise<void>;
  reset: () => void;
};

export type FetchWaitPhase = "requesting" | "waiting";

export type BrowseFetchOptions = {
  pollDelaysMs?: readonly number[];
  timeoutMs?: number;
};

export type FetchAndAwaitResult =
  | { kind: "found"; reply: OmniboxReply; hit: OmniboxHit }
  | { kind: "timeout"; reply: OmniboxReply | null; networkDetail: string | null }
  | { kind: "fetch-error"; message: string }
  | { kind: "query-error"; message: string }
  | { kind: "aborted" };

export const DEFAULT_FETCH_POLL_DELAYS_MS: readonly number[] = [250, 500, 750, 1000, 1500, 2000];
export const DEFAULT_FETCH_TIMEOUT_MS = 60_000;

export function requestFetchNow(scope: Scope, targetUrl: string): Promise<void> {
  return control.requestCrawl(scope, {
    pattern: targetUrl,
    from: targetUrl,
    limit: 1,
  });
}

function sleepWithAbort(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) {
    return Promise.reject(new Error("aborted"));
  }
  return new Promise<void>((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(new Error("aborted"));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

export async function fetchAndAwaitCapture(
  scope: Scope,
  input: string,
  targetUrl: string,
  signal: AbortSignal,
  onPhase?: (phase: FetchWaitPhase) => void,
  options?: BrowseFetchOptions,
): Promise<FetchAndAwaitResult> {
  if (signal.aborted) return { kind: "aborted" };
  onPhase?.("requesting");
  try {
    await requestFetchNow(scope, targetUrl);
  } catch (error: unknown) {
    if (signal.aborted) return { kind: "aborted" };
    return {
      kind: "fetch-error",
      message: error instanceof Error ? error.message : String(error),
    };
  }
  if (signal.aborted) return { kind: "aborted" };
  onPhase?.("waiting");

  const pollDelays = options?.pollDelaysMs ?? DEFAULT_FETCH_POLL_DELAYS_MS;
  const timeoutMs = options?.timeoutMs ?? DEFAULT_FETCH_TIMEOUT_MS;
  const deadline = Date.now() + timeoutMs;
  let attempt = 0;
  let lastReply: OmniboxReply | null = null;
  let lastNetworkDetail: string | null = null;

  while (!signal.aborted) {
    const delay = pollDelays[Math.min(attempt, pollDelays.length - 1)] ?? 2000;
    const remaining = deadline - Date.now();
    if (remaining <= 0) {
      return { kind: "timeout", reply: lastReply, networkDetail: lastNetworkDetail };
    }
    try {
      await sleepWithAbort(Math.min(delay, remaining), signal);
    } catch {
      return { kind: "aborted" };
    }
    if (signal.aborted) return { kind: "aborted" };
    attempt += 1;
    try {
      const reply = await control.query(input, signal, scope);
      if (signal.aborted) return { kind: "aborted" };
      if (reply.mode === "navigation" && reply.results.length > 0) {
        return { kind: "found", reply, hit: reply.results[0] };
      }
      lastReply = reply;
      lastNetworkDetail = null;
    } catch (error: unknown) {
      if (signal.aborted) return { kind: "aborted" };
      const message = error instanceof Error ? error.message : String(error);
      if (isMissingHolderError(message)) {
        lastReply = null;
        lastNetworkDetail = message;
      } else {
        return { kind: "query-error", message };
      }
    }
  }
  return { kind: "aborted" };
}

export function useFetchNow(scope: Scope, targetUrl: string, onComplete?: () => void): FetchNowState {
  const [status, setStatus] = useState<FetchNowStatus>("idle");
  const [error, setError] = useState<string | null>(null);
  const runId = useRef(0);
  const busy = useRef(false);

  useEffect(() => {
    runId.current += 1;
    busy.current = false;
    setStatus("idle");
    setError(null);
  }, [scope.generation, scope.networkId, targetUrl]);

  useEffect(
    () => () => {
      runId.current += 1;
    },
    [],
  );

  async function fetchNow() {
    if (busy.current || !targetUrl.trim()) return;
    busy.current = true;
    const current = ++runId.current;
    setStatus("pending");
    setError(null);
    try {
      await requestFetchNow(scope, targetUrl);
      if (runId.current !== current) return;
      busy.current = false;
      setStatus("requested");
      onComplete?.();
    } catch (reason) {
      if (runId.current !== current) return;
      busy.current = false;
      setStatus("error");
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  function reset() {
    runId.current += 1;
    busy.current = false;
    setStatus("idle");
    setError(null);
  }

  return {
    status,
    error,
    isPending: status === "pending",
    requested: status === "requested",
    fetchNow,
    reset,
  };
}
