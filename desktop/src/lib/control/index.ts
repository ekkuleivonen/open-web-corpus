import { invoke } from "@tauri-apps/api/core";
import { formatTime } from "@/lib/text";
import { sampleMemberId, sampleOwnPeers, sampleRemovals } from "./samples";
import type {
  AccessRequest,
  FirstPeer,
  UpdateReview,
  RemoteCheck,
  CrawlRequest,
  Connection,
  Choices,
  Target,
  DiaryEntry,
  Member,
  NetworkEntry,
  NetworkRecord,
  NetworkStatus,
  NewCrawl,
  NewRemoval,
  Role,
  OwnPeer,
  QueryResult,
  RecordChange,
  Removal,
  TableInfo,
  Value,
} from "./types";

export type * from "./types";

let generation = 0;
let crawls: CrawlRequest[] = [];

export function connectionGeneration() {
  return generation;
}

async function choices(command: string, args = {}) {
  const result = await invoke<Choices>(command, args);
  if (result.generation < generation) throw new Error("The connection changed.");
  if (result.generation !== generation) crawls = [];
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

const SAMPLE_DELAY_MS = 250;

function sample<T>(value: T): Promise<T> {
  return new Promise((resolve) => setTimeout(() => resolve(structuredClone(value)), SAMPLE_DELAY_MS));
}

type Answer = { columns: string[]; rows: Value[][] };

async function sql(query: string, signal?: AbortSignal): Promise<QueryResult> {
  const [id] = crypto.getRandomValues(new Uint32Array(1));
  const startedAt = performance.now();
  const runGeneration = generation;
  const cancel = () => void invoke("cancel_sql", { id, generation: runGeneration });
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const answer = await workspace<Answer>("sql", { id, sql: query });
    return { ...answer, elapsedMs: Math.round(performance.now() - startedAt) };
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

function typeName(arrowType: string) {
  if (/^(Large)?Utf8(View)?$/.test(arrowType)) return "text";
  if (/^U?Int\d+$/.test(arrowType)) return "integer";
  if (/^Float\d+$/.test(arrowType)) return "float";
  if (arrowType === "Boolean") return "boolean";
  if (arrowType.startsWith("Timestamp")) return "timestamp";
  return arrowType;
}

function columnOf(answer: QueryResult, name: string) {
  const index = answer.columns.indexOf(name);
  if (index < 0) throw new Error(`the peer's answer has no ${name} column`);
  return answer.rows.map((row) => String(row[index]));
}

async function accessRequests(): Promise<AccessRequest[]> {
  const requests = await workspace<{ memberId: string; askedAtMillis: number; note: string | null }[]>("access_requests");
  return requests.map(({ askedAtMillis, ...request }) => ({ ...request, askedAt: formatTime(askedAtMillis) }));
}

async function members(): Promise<Member[]> {
  const record = await workspace<NetworkRecord>("network_record");
  return [
    ...record.owners.map((memberId): Member => ({ memberId, role: "owner" })),
    ...record.admins
      .filter((memberId) => !record.owners.includes(memberId))
      .map((memberId): Member => ({ memberId, role: "admin" })),
  ];
}

async function setRole({ memberId, role, current }: { memberId: string; role: Role; current: Role }): Promise<void> {
  if (current === "owner" && role === "admin") await workspace("step_down");
  else if (role === "owner") await workspace("make_owner", { memberId });
  else if (role === "admin") await workspace("make_admin", { memberId });
  else if (current === "admin" && role === "member") await workspace("remove_admin", { memberId });
  else throw new Error(`A ${current} cannot be made ${role}.`);
}

async function tables(): Promise<TableInfo[]> {
  const shown = await sql("SHOW TABLES");
  const schemas = columnOf(shown, "table_schema");
  const names = columnOf(shown, "table_name").filter((_, row) => schemas[row] !== "information_schema");
  return Promise.all(
    names.map(async (name) => {
      const described = await sql(`DESCRIBE ${name}`);
      const types = columnOf(described, "data_type");
      return {
        name,
        columns: columnOf(described, "column_name").map((column, row) => ({ name: column, type: typeName(types[row]) })),
      };
    }),
  );
}

export const control = {
  diary: (generation: number) => invoke<DiaryEntry[]>("diary", { generation }),
  status,
  savedConnections: () => choices("saved_connections"),
  selectConnection: (target: Target | null) => choices("select_connection", { target, generation }),
  confirmConnection: (connection: Connection) => choices("confirm_connection", { generation, connection }),
  peerAction: (action: "start" | "stop" | "restart", generation: number) => choices("peer_action", { action, generation }),
  inspectUpdate: (ssh: string) => invoke<UpdateReview>("inspect_update", { ssh }),
  updateRemote: (installed: UpdateReview["installed"]) => workspace<void>("update_remote", { installed }),
  checkRemote: (ssh: string) => invoke<RemoteCheck>("check_remote", { ssh }),
  prepareRemote: (request: FirstPeer) => workspace<Connection>("prepare_remote", { request }),
  discover: (ssh: string | null, data: string | null = null) => invoke<NetworkEntry[]>("discover", { ssh, data }),
  forgetConnection: (connection: Connection) => choices("forget_connection", { generation, connection }),
  saveConnection: (connection: Connection, previous: Connection | null) => choices("save_connection", { generation, connection, previous }),
  tables,
  sql,
  crawls: async () => [...crawls],
  requestCrawl: async (crawl: NewCrawl): Promise<CrawlRequest> => {
    const requestedAt = formatTime(Date.now());
    const [id, captured, capped] = await workspace<[string, number, boolean]>("crawl", crawl);
    const request: CrawlRequest = {
      id, captured, requestedAt,
      pattern: crawl.pattern,
      site: crawl.pattern.replace(/^\*\./, "").split("/")[0],
      limit: crawl.limit,
      state: "done",
      pending: 0,
      reason: capped ? "Page limit reached" : null,
    };
    crawls = [request, ...crawls.filter((old) => old.id !== id)];
    return request;
  },
  ownPeers: (): Promise<OwnPeer[]> => sample(sampleOwnPeers),
  accessRequests,
  approve: (memberId: string) => workspace<void>("approve", { memberId }),
  removals: (): Promise<Removal[]> => sample(sampleRemovals),
  remove: (removal: NewRemoval): Promise<Removal> => {
    const made: Removal = {
      ...removal,
      id: `removal-${sampleRemovals.length + 1}`,
      removedBy: sampleMemberId,
      removedAt: formatTime(Date.now()),
    };
    sampleRemovals.unshift(made);
    return sample(made);
  },
  members,
  networkRecord: () => workspace<NetworkRecord>("network_record"),
  publishRecord: ({ baseVersion, text }: RecordChange) =>
    workspace<NetworkRecord>("publish_network_record", { baseVersion, text }),
  setRole,
  removeMember: (memberId: string) => workspace<void>("remove_member", { memberId }),
};
