import { invoke } from "@tauri-apps/api/core";
import {
  sampleAccessRequests,
  sampleCrawls,
  sampleMembers,
  sampleMembership,
  sampleNetworks,
  sampleOwnPeers,
  sampleRecord,
  sampleQueryResult,
  sampleRemovals,
  sampleTables,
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
} from "./types";

export type * from "./types";

const SAMPLE_DELAY_MS = 250;
const SAMPLE_QUERY_MS = { least: 4000, most: 9000 };

function sample<T>(value: T, delay = SAMPLE_DELAY_MS, signal?: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => resolve(structuredClone(value)), delay);
    signal?.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        reject(signal.reason);
      },
      { once: true },
    );
  });
}

export const control = {
  status: () => invoke<NetworkStatus>("status"),
  membership: (): Promise<Membership> => sample(sampleMembership),
  networks: (): Promise<NetworkEntry[]> => sample(sampleNetworks),
  selectNetwork: (name: string): Promise<void> => {
    for (const network of sampleNetworks) network.selected = network.name === name;
    return sample(undefined);
  },
  tables: (): Promise<TableInfo[]> => sample(sampleTables),
  sql: (_query: string, signal?: AbortSignal): Promise<QueryResult> => {
    const delay = SAMPLE_QUERY_MS.least + Math.random() * (SAMPLE_QUERY_MS.most - SAMPLE_QUERY_MS.least);
    return sample({ ...sampleQueryResult, elapsedMs: Math.round(delay) }, delay, signal);
  },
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

