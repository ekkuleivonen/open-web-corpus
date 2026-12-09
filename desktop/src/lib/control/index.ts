import { invoke } from "@tauri-apps/api/core";
import {
  sampleAccessRequests,
  sampleCrawls,
  sampleMembership,
  sampleNetworks,
  sampleOwnPeers,
  sampleQueryResult,
  sampleRemovals,
  sampleTables,
} from "./samples";
import type {
  AccessRequest,
  CrawlRequest,
  Membership,
  NetworkEntry,
  NetworkStatus,
  NewCrawl,
  OwnPeer,
  QueryResult,
  Removal,
  TableInfo,
} from "./types";

export type * from "./types";

const SAMPLE_DELAY_MS = 250;

function sample<T>(value: T): Promise<T> {
  return new Promise((resolve) => setTimeout(() => resolve(structuredClone(value)), SAMPLE_DELAY_MS));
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
  sql: (_query: string): Promise<QueryResult> => sample(sampleQueryResult),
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
    return sample(undefined);
  },
  removals: (): Promise<Removal[]> => sample(sampleRemovals),
};

