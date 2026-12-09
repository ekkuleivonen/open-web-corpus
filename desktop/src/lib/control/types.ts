export type PeerStatus = {
  peerId: string;
  activeCrawls: number;
  reach: string | null;
  connectedPeers: number | null;
  listenAddresses: string[];
};

export type NetworkStatus = {
  network: string;
  peer: PeerStatus | null;
};

export type Role = "member" | "admin" | "owner";

export type Membership = {
  memberId: string;
  approved: boolean;
  role: Role;
};

export type NetworkEntry = {
  name: string;
  selected: boolean;
  peer: "running" | "unresponsive" | "stopped";
};

export type Column = {
  name: string;
  type: string;
  meaning: string;
};

export type TableInfo = {
  name: string;
  summary: string;
  columns: Column[];
};

export type Value = string | number | boolean | null;

export type QueryResult = {
  columns: string[];
  rows: Value[][];
  elapsedMs: number;
};

export type CrawlState = "crawling" | "waiting" | "paused" | "done";

export type CrawlRequest = {
  id: string;
  pattern: string;
  site: string;
  limit: number | null;
  state: CrawlState;
  captured: number;
  pending: number;
  reason: string | null;
  requestedAt: string;
};

export type NewCrawl = {
  pattern: string;
  from: string | null;
  limit: number | null;
};

export type OwnPeer = {
  peerId: string;
  thisMachine: boolean;
  online: boolean;
  open: boolean;
  storageOffered: string;
  doing: string;
};

export type AccessRequest = {
  memberId: string;
  askedAt: string;
  note: string | null;
};

export type Member = {
  memberId: string;
  role: Role;
  approvedAt: string;
};

export type NetworkRecord = {
  version: number;
  text: string;
  publishedBy: string;
  publishedAt: string;
};

export type RecordChange = {
  baseVersion: number;
  text: string;
};

export type RemovalKind = "capture" | "page" | "host";

export type NewRemoval = {
  targetKind: RemovalKind;
  target: string;
  note: string | null;
};

export type Removal = {
  id: string;
  target: string;
  targetKind: RemovalKind;
  removedBy: string;
  removedAt: string;
  note: string | null;
};
