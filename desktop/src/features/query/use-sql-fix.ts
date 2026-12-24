import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { agentBridge, type AgentEventEnvelope } from "@/features/agent/bridge";
import { applyAgentEvent, chooseHarness, createAgentTab, startAgentTurn } from "@/features/agent/state";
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

let attempts = 0;

export function useSqlFix(scope: Scope | null, preferredHarnessId: string | null) {
  const queryClient = useQueryClient();
  const [fix, setFix] = useState<SqlFix | null>(null);
  const stopRef = useRef<(() => void) | null>(null);

  const stop = () => {
    stopRef.current?.();
    stopRef.current = null;
  };

  useEffect(
    () => () => {
      stop();
      setFix(null);
    },
    [scope?.generation, scope?.networkId],
  );

  const start = async (target: SqlFixTarget, error: string) => {
    if (!scope) return;
    stop();
    attempts += 1;
    const tabId = `sql-fix-${attempts}`;
    let tab = startAgentTurn(createAgentTab(tabId), "", [], true);
    let stopped = false;
    let sessionId: string | null = null;
    let unlisten: (() => void) | null = null;

    const close = () => {
      if (stopped) return;
      stopped = true;
      unlisten?.();
      if (sessionId) void agentBridge.closeSession(sessionId).catch(() => {});
    };
    const finish = (next: SqlFix) => {
      if (stopped) return;
      close();
      setFix(next);
    };
    const fail = (error: unknown) =>
      finish({ status: "failed", target, message: error instanceof Error ? error.message : String(error) });

    const receive = ({ tabId: owner, event }: AgentEventEnvelope) => {
      if (stopped || owner !== tabId) return;
      if (event.type === "turnError") return fail(event.message);
      if (event.type === "closed") return fail("The AI harness stopped.");
      tab = applyAgentEvent(tab, event);
      if (event.type === "turnDone") {
        if (tab.lastTurnOutcome !== "completed") return fail("The AI harness stopped.");
        return finish({ status: "ready", target, proposal: readSqlFixProposal(tab) });
      }
    };

    stopRef.current = close;
    setFix({ status: "running", target });
    try {
      const harnesses = await queryClient.fetchQuery({
        queryKey: ["agent", "harnesses"],
        queryFn: () => agentBridge.harnesses(),
        networkMode: "always",
        staleTime: 30_000,
      });
      if (stopped) return;
      const harness = chooseHarness(harnesses, preferredHarnessId);
      if (!harness) return fail("No AI harness found. Set one up in Agent.");
      const stopListening = await agentBridge.listen(receive);
      if (stopped) return stopListening();
      unlisten = stopListening;
      const started = await agentBridge.startSqlFix({
        tabId,
        generation: scope.generation,
        networkId: scope.networkId,
        harnessOverride: harness.id,
      });
      if (stopped) {
        void agentBridge.closeSession(started).catch(() => {});
        return;
      }
      sessionId = started;
      await agentBridge.sendSqlFix(started, { sql: target.sql, error });
    } catch (error: unknown) {
      fail(error);
    }
  };

  const dismiss = () => {
    stop();
    setFix(null);
  };

  return { fix, start, dismiss };
}
