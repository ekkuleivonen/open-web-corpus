import { invoke } from "@tauri-apps/api/core";
import { formatTime } from "@/lib/text";
import type {
  FirstPeer,
  UpdateReview,
  RemoteCheck,
  CrawlRequest,
  Connection,
  Choices,
  Target,
  DiaryEntry,
  NetworkEntry,
  NetworkStatus,
  NewCrawl,
  QueryResult,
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
};
