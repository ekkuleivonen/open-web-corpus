import { invoke } from "@tauri-apps/api/core";
import { formatTime } from "@/lib/text";
import { sampleCrawls, sampleMemberId, sampleOwnPeers, sampleRemovals } from "./samples";
import type {
  AccessRequest,
  CrawlRequest,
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

const SAMPLE_DELAY_MS = 250;

function sample<T>(value: T): Promise<T> {
  return new Promise((resolve) => setTimeout(() => resolve(structuredClone(value)), SAMPLE_DELAY_MS));
}

type Answer = { columns: string[]; rows: Value[][] };

async function sql(query: string, signal?: AbortSignal): Promise<QueryResult> {
  const [id] = crypto.getRandomValues(new Uint32Array(1));
  const startedAt = performance.now();
  const cancel = () => void invoke("cancel_sql", { id });
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const answer = await invoke<Answer>("sql", { id, sql: query });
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
  const requests = await invoke<{ memberId: string; askedAtMillis: number; note: string | null }[]>("access_requests");
  return requests.map(({ askedAtMillis, ...request }) => ({ ...request, askedAt: formatTime(askedAtMillis) }));
}

async function members(): Promise<Member[]> {
  const record = await invoke<NetworkRecord>("network_record");
  return [
    ...record.owners.map((memberId): Member => ({ memberId, role: "owner" })),
    ...record.admins
      .filter((memberId) => !record.owners.includes(memberId))
      .map((memberId): Member => ({ memberId, role: "admin" })),
  ];
}

async function setRole({ memberId, role, current }: { memberId: string; role: Role; current: Role }): Promise<void> {
  if (current === "owner" && role === "admin") await invoke("step_down");
  else if (role === "owner") await invoke("make_owner", { memberId });
  else if (role === "admin") await invoke("make_admin", { memberId });
  else if (current === "admin" && role === "member") await invoke("remove_admin", { memberId });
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
  diary: (network: string) => invoke<DiaryEntry[]>("diary", { network }),
  status: () => invoke<NetworkStatus>("status"),
  start: (network: string) => invoke<string>("start", { network }),
  networks: () => invoke<NetworkEntry[]>("networks"),
  selectNetwork: (name: string) => invoke<void>("select_network", { name }),
  tables,
  sql,
  crawls: (): Promise<CrawlRequest[]> => sample(sampleCrawls),
  requestCrawl: (crawl: NewCrawl): Promise<CrawlRequest> => {
    const site = crawl.pattern.replace(/^\*\./, "").split("/")[0];
    const request: CrawlRequest = {
      id: `crawl-${sampleCrawls.length + 1}`,
      pattern: crawl.pattern,
      site,
      limit: crawl.limit,
      state: "waiting",
      captured: 0,
      pending: 0,
      reason: null,
      requestedAt: formatTime(Date.now()),
    };
    sampleCrawls.unshift(request);
    return sample(request);
  },
  ownPeers: (): Promise<OwnPeer[]> => sample(sampleOwnPeers),
  accessRequests,
  approve: (memberId: string) => invoke<void>("approve", { memberId }),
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
  networkRecord: () => invoke<NetworkRecord>("network_record"),
  publishRecord: ({ baseVersion, text }: RecordChange) =>
    invoke<NetworkRecord>("publish_network_record", { baseVersion, text }),
  setRole,
  removeMember: (memberId: string) => invoke<void>("remove_member", { memberId }),
};
