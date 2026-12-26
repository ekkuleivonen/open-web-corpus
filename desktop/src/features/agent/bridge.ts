import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export const AGENT_EVENT = "agent-event";

export type HarnessInfo = {
  id: string;
  displayName: string;
  available: boolean;
  isClaude: boolean;
  detail: string;
};

export type ModelInfo = {
  id: string;
  name: string;
  isDefault: boolean;
  levels: string[];
};

export type ModelChoice = {
  model: string | null;
  level: string | null;
};

export type AgentEvent =
  | { type: "ready"; displayName: string }
  | { type: "statusMessage"; text: string }
  | { type: "choiceUnavailable" }
  | { type: "textDelta"; text: string }
  | { type: "toolCall"; id: string; name?: string | null; rawInput?: unknown }
  | {
      type: "toolCallUpdate";
      id: string;
      name?: string | null;
      status?: string | null;
      rawInput?: unknown;
      rawOutput?: unknown;
      outputText?: string | null;
    }
  | { type: "permissionRequest"; requestId: string; toolName: string; rawInput?: unknown }
  | { type: "turnDone"; stopReason: string }
  | { type: "turnError"; message: string }
  | { type: "closed" };

export type AgentEventEnvelope = {
  sessionId: string;
  tabId: string;
  event: AgentEvent;
};

export type CrawlWakeupPromptContext = {
  kind: "crawlWakeup";
  crawlKey: string;
  outcome: "finished" | "limitReached" | "leftList" | "gone" | "statusLost";
  captures?: number;
  redirects?: number;
  flagged?: number;
  readyCaptures?: number;
  readyLastKnown: boolean;
  stalledIndexing: boolean;
  moved?: string | null;
  lost?: boolean;
};

export type SelectedElement = {
  tag: string;
  id: string | null;
  classes: string[];
};

export type Selection =
  | {
      kind: "text";
      selectedText: string;
      element: SelectedElement | null;
      ancestorPath: SelectedElement[];
      commonAncestor: SelectedElement | null;
    }
  | { kind: "json"; path: string; arrayIndices: number[]; raw: string }
  | { kind: "csv"; rowIndex: number; columnIndex: number; value: string };

export type SimilarCapture = { captureId: string; url: string };

export type AgentPromptContext =
  | {
      kind: "browse";
      url: string;
      site: string;
      title?: string | null;
      captureId?: string | null;
      observedAt?: string | null;
      row?: { table: string; fields: Record<string, string> } | null;
      selections?: Selection[];
      excerpt?: string;
      similar?: SimilarCapture[];
    }
  | {
      kind: "sql";
      sql: string;
      summary?: string | null;
      error?: string | null;
    }
  | {
      kind: "view";
      name: string;
      sql?: string | null;
      description?: string | null;
    }
  | CrawlWakeupPromptContext;

export type StartSessionArgs = {
  tabId: string;
  generation: number;
  networkId: string;
  harnessOverride: string | null;
};

export type SqlFixRequest = {
  sql: string;
  error: string;
};

export type AgentBridge = {
  harnesses: (refresh?: boolean) => Promise<HarnessInfo[]>;
  models: (harness: string) => Promise<ModelInfo[]>;
  startSession: (args: StartSessionArgs) => Promise<string>;
  startSqlFix: (args: StartSessionArgs) => Promise<string>;
  startViewProposal: (args: StartSessionArgs) => Promise<string>;
  sendSqlFix: (sessionId: string, request: SqlFixRequest) => Promise<void>;
  prompt: (
    sessionId: string,
    prompt: string,
    contexts?: readonly AgentPromptContext[],
    choice?: ModelChoice,
  ) => Promise<void>;
  respondPermission: (sessionId: string, requestId: string, allow: boolean) => Promise<void>;
  cancelTurn: (sessionId: string) => Promise<void>;
  closeSession: (sessionId: string) => Promise<void>;
  listen: (handler: (envelope: AgentEventEnvelope) => void) => Promise<() => void>;
};

const defaultBridge: AgentBridge = {
  harnesses: (refresh) => invoke<HarnessInfo[]>("agent_harnesses", { refresh: Boolean(refresh) }),
  models: (harness) => invoke<ModelInfo[]>("agent_models", { harness }),
  startSession: (args) =>
    invoke<string>("agent_start_session", {
      tabId: args.tabId,
      generation: args.generation,
      networkId: args.networkId,
      harnessOverride: args.harnessOverride,
    }),
  startSqlFix: (args) =>
    invoke<string>("agent_start_sql_fix", {
      tabId: args.tabId,
      generation: args.generation,
      networkId: args.networkId,
      harnessOverride: args.harnessOverride,
    }),
  startViewProposal: (args) =>
    invoke<string>("agent_start_view_proposal", {
      tabId: args.tabId,
      generation: args.generation,
      networkId: args.networkId,
      harnessOverride: args.harnessOverride,
    }),
  sendSqlFix: (sessionId, request) => invoke<void>("agent_send_sql_fix", { sessionId, request }),
  prompt: (sessionId, prompt, contexts, choice) =>
    invoke<void>("agent_prompt", {
      sessionId,
      prompt,
      contexts: contexts && contexts.length > 0 ? [...contexts] : undefined,
      choice,
    }),
  respondPermission: (sessionId, requestId, allow) =>
    invoke<void>("agent_respond_permission", { sessionId, requestId, allow }),
  cancelTurn: (sessionId) => invoke<void>("agent_cancel_turn", { sessionId }),
  closeSession: (sessionId) => invoke<void>("agent_close_session", { sessionId }),
  listen: async (handler) => {
    try {
      return await listen<AgentEventEnvelope>(AGENT_EVENT, (event) => handler(event.payload));
    } catch {
      return () => {};
    }
  },
};

let overrideBridge: AgentBridge | null = null;

export function setAgentBridgeOverride(bridge: AgentBridge | null) {
  overrideBridge = bridge;
}

export const agentBridge: AgentBridge = {
  harnesses: (refresh) => (overrideBridge ?? defaultBridge).harnesses(refresh),
  models: (harness) => (overrideBridge ?? defaultBridge).models(harness),
  startSession: (args) => (overrideBridge ?? defaultBridge).startSession(args),
  startSqlFix: (args) => (overrideBridge ?? defaultBridge).startSqlFix(args),
  startViewProposal: (args) => (overrideBridge ?? defaultBridge).startViewProposal(args),
  sendSqlFix: (sessionId, request) => (overrideBridge ?? defaultBridge).sendSqlFix(sessionId, request),
  prompt: (sessionId, prompt, contexts, choice) =>
    (overrideBridge ?? defaultBridge).prompt(sessionId, prompt, contexts, choice),
  respondPermission: (sessionId, requestId, allow) =>
    (overrideBridge ?? defaultBridge).respondPermission(sessionId, requestId, allow),
  cancelTurn: (sessionId) => (overrideBridge ?? defaultBridge).cancelTurn(sessionId),
  closeSession: (sessionId) => (overrideBridge ?? defaultBridge).closeSession(sessionId),
  listen: (handler) => (overrideBridge ?? defaultBridge).listen(handler),
};
