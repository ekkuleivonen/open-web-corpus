import { invoke } from "@tauri-apps/api/core";
import {
  sampleAccessRequests,
  sampleCrawls,
  sampleMembers,
  sampleMembership,
  sampleNetworks,
  sampleOwnPeers,
  sampleRecord,
  sampleRemovals,
} from "./samples";
import type {
  AccessRequest,
  CrawlRequest,
  Member,
  Membership,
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
  status: () => invoke<NetworkStatus>("status"),
  start: (network: string) => invoke<string>("start", { network }),
  membership: (): Promise<Membership> => sample(sampleMembership),
  networks: (): Promise<NetworkEntry[]> => sample(sampleNetworks),
  selectNetwork: (name: string): Promise<void> => {
    for (const network of sampleNetworks) network.selected = network.name === name;
    return sample(undefined);
  },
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
      requestedAt: new Date().toISOString().slice(0, 16).replace("T", " "),
    };
    sampleCrawls.unshift(request);
    return sample(request);
  },
  ownPeers: (): Promise<OwnPeer[]> => sample(sampleOwnPeers),
  accessRequests: (): Promise<AccessRequest[]> => sample(sampleAccessRequests),
  approve: (memberId: string): Promise<void> => {
    const index = sampleAccessRequests.findIndex((request) => request.memberId === memberId);
    if (index >= 0) sampleAccessRequests.splice(index, 1);
    sampleMembers.push({ memberId, role: "member", approvedAt: new Date().toISOString().slice(0, 16).replace("T", " ") });
    return sample(undefined);
  },
  removals: (): Promise<Removal[]> => sample(sampleRemovals),
  remove: (removal: NewRemoval): Promise<Removal> => {
    const made: Removal = {
      ...removal,
      id: `removal-${sampleRemovals.length + 1}`,
      removedBy: sampleMembership.memberId,
      removedAt: new Date().toISOString().slice(0, 16).replace("T", " "),
    };
    sampleRemovals.unshift(made);
    return sample(made);
  },
  members: (): Promise<Member[]> => sample(sampleMembers),
  networkRecord: (): Promise<NetworkRecord> => sample(sampleRecord),
  publishRecord: (change: RecordChange): Promise<NetworkRecord> => {
    if (change.baseVersion !== sampleRecord.version) {
      return Promise.reject(new Error(`Version ${sampleRecord.version} was published while you edited. Reload it and make your change again.`));
    }
    Object.assign(sampleRecord, {
      version: sampleRecord.version + 1,
      text: change.text,
      publishedBy: sampleMembership.memberId,
      publishedAt: new Date().toISOString().slice(0, 16).replace("T", " "),
    });
    return sample(sampleRecord);
  },
  setRole: ({ memberId, role }: { memberId: string; role: Role }): Promise<void> => {
    const member = sampleMembers.find((candidate) => candidate.memberId === memberId);
    if (member) member.role = role;
    if (memberId === sampleMembership.memberId) sampleMembership.role = role;
    return sample(undefined);
  },
  removeMember: (memberId: string): Promise<void> => {
    const index = sampleMembers.findIndex((member) => member.memberId === memberId);
    if (index >= 0) sampleMembers.splice(index, 1);
    return sample(undefined);
  },
};

