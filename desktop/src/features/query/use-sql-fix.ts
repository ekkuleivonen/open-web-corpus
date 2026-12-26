import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { agentBridge } from "@/features/agent/bridge";
import { runOneShot } from "@/features/agent/one-shot";
import {
  type SqlFixProposal,
  type SqlFixTarget,
  readSqlFixProposal,
} from "@/features/query/sql-fix-state";
import type { Scope } from "@/lib/control";

export type SqlFix =
  | { status: "running"; target: SqlFixTarget }
  | { status: "ready"; target: SqlFixTarget; proposal: SqlFixProposal }
  | { status: "failed"; target: SqlFixTarget; message: string };

export function useSqlFix(scope: Scope | null, preferredHarnessId: string | null) {
  const queryClient = useQueryClient();
  const [fix, setFix] = useState<SqlFix | null>(null);
  const stopRef = useRef<(() => void) | null>(null);

  const dismiss = () => {
    stopRef.current?.();
    stopRef.current = null;
    setFix(null);
  };

  useEffect(() => dismiss, [scope?.generation, scope?.networkId]);

  const start = (target: SqlFixTarget, error: string) => {
    if (!scope) return;
    stopRef.current?.();
    setFix({ status: "running", target });
    stopRef.current = runOneShot({
      queryClient,
      scope,
      preferredHarnessId,
      name: "sql-fix",
      startSession: agentBridge.startSqlFix,
      send: (sessionId) => agentBridge.sendSqlFix(sessionId, { sql: target.sql, error }),
      onDone: (tab) => setFix({ status: "ready", target, proposal: readSqlFixProposal(tab) }),
      onFailed: (message) => setFix({ status: "failed", target, message }),
    });
  };

  return { fix, start, dismiss };
}
