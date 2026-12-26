import type { QueryClient } from "@tanstack/react-query";
import { type AgentEventEnvelope, type StartSessionArgs, agentBridge } from "@/features/agent/bridge";
import { type AgentTab, applyAgentEvent, chooseHarness, createAgentTab, startAgentTurn } from "@/features/agent/state";
import type { Scope } from "@/lib/control";

let attempts = 0;

export function runOneShot({
  queryClient,
  scope,
  preferredHarnessId,
  name,
  startSession,
  send,
  onProgress,
  onDone,
  onFailed,
}: {
  queryClient: QueryClient;
  scope: Scope;
  preferredHarnessId: string | null;
  name: string;
  startSession: (args: StartSessionArgs) => Promise<string>;
  send: (sessionId: string) => Promise<void>;
  onProgress?: (tab: AgentTab) => void;
  onDone: (tab: AgentTab) => void;
  onFailed: (message: string) => void;
}): () => void {
  attempts += 1;
  const tabId = `${name}-${attempts}`;
  let tab = startAgentTurn(createAgentTab(tabId), "", [], true);
  let stopped = false;
  let sessionId: string | null = null;
  let unlisten: (() => void) | null = null;

  const stop = () => {
    if (stopped) return;
    stopped = true;
    unlisten?.();
    if (sessionId) void agentBridge.closeSession(sessionId).catch(() => {});
  };
  const fail = (error: unknown) => {
    if (stopped) return;
    stop();
    onFailed(error instanceof Error ? error.message : String(error));
  };
  const receive = ({ tabId: owner, event }: AgentEventEnvelope) => {
    if (stopped || owner !== tabId) return;
    if (event.type === "turnError") return fail(event.message);
    if (event.type === "closed") return fail("The AI harness stopped.");
    tab = applyAgentEvent(tab, event);
    if (event.type !== "turnDone") return onProgress?.(tab);
    if (tab.lastTurnOutcome !== "completed") return fail("The AI harness stopped.");
    stop();
    onDone(tab);
  };

  async function run() {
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
    const started = await startSession({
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
    await send(started);
  }
  run().catch(fail);
  return stop;
}
