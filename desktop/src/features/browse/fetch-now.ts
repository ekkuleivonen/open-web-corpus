import { useEffect, useRef, useState } from "react";
import { control, type Scope } from "@/lib/control";

export type FetchNowStatus = "idle" | "pending" | "requested" | "error";

export type FetchNowState = {
  status: FetchNowStatus;
  error: string | null;
  isPending: boolean;
  requested: boolean;
  fetchNow: () => Promise<void>;
  reset: () => void;
};

export function requestFetchNow(scope: Scope, targetUrl: string): Promise<void> {
  return control.requestCrawl(scope, {
    pattern: targetUrl,
    from: targetUrl,
    limit: 1,
  });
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
