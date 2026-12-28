import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { formatDataType, quoteIdentifier } from "@/lib/sql";
import type {
  AppUpdateStatus,
  BrowserCheck,
  DeleteReview,
  DeleteViewRequest,
  Member,
  Operation,
  FleetReply,
  RemoteAction,
  SaveViewRequest,
  SetupInput,
  SetupReview,
  Limits,
  UpdateReview,
  Scope,
  Connection,
  Choices,
  Target,
  LogEntry,
  LogLevel,
  PeerEntry,
  NetworkStatus,
  NetworkView,
  CrawlStatus,
  NewCrawl,
  BadPattern,
  CrawlChoice,
  QueryResult,
  OmniboxReply,
  TableInfo,
  ViewInfo,
  ComputerReview,
  Pending,
  SignIn,
} from "./types";

export type * from "./types";

let generation = 0;

export function connectionGeneration() {
  return generation;
}

async function choices(command: string, args = {}) {
  const result = await invoke<Choices>(command, args);
  if (result.generation < generation) throw new Error("The connection changed.");
  generation = result.generation;
  return result;
}

async function status({ queryKey }: { queryKey: readonly unknown[] }) {
  const result = await invoke<NetworkStatus>("status");
  if (result.generation !== generation || result.generation !== queryKey[1]) throw new Error("The connection changed.");
  return result;
}

async function workspace<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  const current = generation;
  const result = await invoke<T>(command, { ...args, generation: current });
  if (current !== generation) throw new Error("The connection changed.");
  return result;
}

type Answer = Omit<QueryResult, "elapsedMs">;
type RawOmniboxReply = Omit<OmniboxReply, "elapsedMs">;

async function query(
  input: string,
  signal?: AbortSignal,
  scope?: Scope,
  limit?: number,
): Promise<OmniboxReply> {
  signal?.throwIfAborted();
  if (scope && scope.generation !== generation) throw new Error("The connection changed.");
  const [id] = crypto.getRandomValues(new Uint32Array(1));
  const startedAt = performance.now();
  const runGeneration = generation;
  const cancel = () => void invoke("cancel_query", { id, generation: runGeneration });
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const reply = await workspace<RawOmniboxReply>("query", {
      id,
      input,
      limit: limit ?? null,
      networkId: scope?.networkId ?? null,
    });
    return { ...reply, elapsedMs: Math.round(performance.now() - startedAt) };
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

async function sql(query: string, signal?: AbortSignal, scope?: Scope): Promise<QueryResult> {
  signal?.throwIfAborted();
  if (scope && scope.generation !== generation) throw new Error("The connection changed.");
  const [id] = crypto.getRandomValues(new Uint32Array(1));
  const startedAt = performance.now();
  const runGeneration = generation;
  const cancel = () => void invoke("cancel_sql", { id, generation: runGeneration });
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const answer = await workspace<Answer>("sql", { id, sql: query, networkId: scope?.networkId ?? null });
    return { ...answer, elapsedMs: Math.round(performance.now() - startedAt) };
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

function columnOf(answer: QueryResult, name: string) {
  const index = answer.columns.indexOf(name);
  if (index < 0) throw new Error(`the peer's answer has no ${name} column`);
  return answer.rows.map((row) => String(row[index]));
}

async function tables(): Promise<TableInfo[]> {
  const shown = await sql("SHOW TABLES");
  const schemas = columnOf(shown, "table_schema");
  const names = columnOf(shown, "table_name").filter((_, row) => schemas[row] === "public");
  return Promise.all(
    names.map(async (name) => {
      const described = await sql(`DESCRIBE ${quoteIdentifier(name)}`);
      const types = columnOf(described, "data_type");
      return {
        name,
        columns: columnOf(described, "column_name").map((column, row) => ({
          name: column,
          type: formatDataType(types[row]),
        })),
      };
    }),
  );
}

async function functions(): Promise<string[]> {
  const [known, search] = await Promise.all([
    sql("SELECT DISTINCT routine_name FROM information_schema.routines"),
    sql("SELECT url FROM search('a') LIMIT 0").then(() => ["search"], () => []),
  ]);
  return [...columnOf(known, "routine_name"), ...search];
}

async function fleet<T>(command: string, member: Member, args: Record<string, unknown>): Promise<T> {
  if (member.generation !== generation) throw new Error("The connection changed.");
  return workspace<T>(command, { member, ...args });
}

export const control = {
  fleetPeer: (member: Member, operation: Operation) => fleet<FleetReply>("fleet_peer", member, { operation }),
  checkMember: (member: Member, destination: Target) => fleet<UpdateReview>("check_member", member, { destination }),
  changeMember: (member: Member, installed: UpdateReview["installed"], action: RemoteAction, recovery: boolean) =>
    fleet<void>("change_member", member, { installed, action, recovery }),
  sshHosts: () => invoke<{ name: string; address: string | null }[]>("ssh_hosts"),
  signIn: (ssh: string, key: string | null, password: string | null) =>
    invoke<SignIn>("sign_in", { ssh, key, password }),
  reviewComputer: (ssh: string) => invoke<ComputerReview>("review_computer", { ssh }),
  addComputer: (ssh: string, review: ComputerReview, keep: "mine" | "theirs" | null) =>
    choices("add_computer", { generation, ssh, review, keep }),
  removeComputer: (peerId: string, ssh: string | null, discard: boolean) =>
    choices("remove_computer", { generation, peerId, ssh, discard }),
  markComputers: (peerId: string | null, pending: Pending | null) =>
    choices("mark_computers", { generation, peerId, pending }),
  forgetComputer: (ssh: string) => choices("forget_computer", { generation, ssh }),
  olderData: () => invoke<{ folder: string; bytes: number }[]>("older_data"),
  logs: (generation: number, level: LogLevel | null) => invoke<LogEntry[]>("logs", { generation, level }),
  status,
  setBrowserSandbox: (allowNoSandbox: boolean, expected: number) => {
    if (generation !== expected) throw new Error("The connection changed.");
    return workspace<BrowserCheck>("set_browser_sandbox", { allowNoSandbox });
  },
  reinstallBrowser: (expected: number) => {
    if (generation !== expected) throw new Error("The connection changed.");
    return workspace<BrowserCheck>("reinstall_browser");
  },
  reports: (scope: Scope) => {
    if (scope.generation !== generation) throw new Error("The connection changed.");
    return workspace<NetworkView>("peer_reports", { networkId: scope.networkId });
  },
  chooseSetupFile: () => invoke<string | null>("choose_setup_file"),
  reviewSetup: (input: SetupInput) => workspace<SetupReview>("review_setup", { input }),
  finishSetup: (input: SetupInput, fingerprint: string, limits: Limits, replace: boolean, generation: number, discard = false) =>
    choices("finish_setup", { generation, input, confirmation: { fingerprint, limits, replace, discard } }),
  quickStart: (generation: number) => choices("quick_start", { generation }),
  reviewDelete: () => workspace<DeleteReview | null>("review_delete"),
  deletePeer: (fingerprint: string, discard: boolean) => choices("delete_peer", { fingerprint, discard, generation }),
  cancelRemoval: (id: string) => emit(`cancel-removal-${id}`),
  suggestedNetworkName: () => invoke<string | null>("suggested_network_name"),
  networkInvitation: (name: string | null) => workspace<string>("network_invitation", { name }),
  savedConnections: () => choices("saved_connections"),
  selectConnection: (target: Target) => choices("select_connection", { target, generation }),
  confirmConnection: (connection: Connection) => choices("confirm_connection", { generation, connection }),
  peerAction: (action: "start" | "stop" | "restart" | "update", generation: number) => choices("peer_action", { action, generation }),
  discover: (ssh: string | null, data: string | null = null) => invoke<PeerEntry | null>("discover", { ssh, data }),
  forgetConnection: (connection: Connection) => choices("forget_connection", { generation, connection }),
  functions,
  tables,
  sql,
  query,
  listCrawls: (scope: Scope) => invoke<CrawlStatus[]>("list_crawls", { ...scope }),
  crawlStatus: (scope: Scope, key: string) => invoke<CrawlStatus | null | "statusLost">("crawl_status", { ...scope, key }),
  checkPattern: (pattern: string) => invoke<BadPattern | null>("check_pattern", { pattern }),
  crawlChoices: (start: string) => invoke<CrawlChoice[]>("crawl_choices", { start }),
  patternStart: (pattern: string) => invoke<string | null>("pattern_start", { pattern }),
  requestCrawl: (scope: Scope, request: NewCrawl) =>
    invoke<void>("crawl", { ...scope, request }),
  appUpdateStatus: () => invoke<AppUpdateStatus>("app_update_status"),
  checkAppUpdate: (force: boolean) => invoke<AppUpdateStatus>("check_app_update", { force }),
  stageFleetUpdate: (targetVersion: string) => invoke<AppUpdateStatus>("stage_fleet_update", { targetVersion }),
  applyAppUpdate: () => invoke<void>("apply_app_update"),
  listViews: (scope: Scope) => invoke<ViewInfo[]>("list_views", { ...scope }),
  saveView: (scope: Scope, request: SaveViewRequest) => invoke<ViewInfo>("save_view", { ...scope, request }),
  deleteView: (scope: Scope, request: DeleteViewRequest) => invoke<string[]>("delete_view", { ...scope, request }),
};
