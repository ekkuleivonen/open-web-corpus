export type PeerStatus = {
  pendingApproval: boolean;
  peerId: string;
  activeCrawls: number;
  reach: string | null;
  connectedPeers: number | null;
  listenAddresses: string[];
  memberId: string | null;
  role: Role | null;
};

export type Target = { ssh: string | null; network: string; data: string | null };
export type Connection = { target: Target; networkId: string | null; peerId: string };

export type Choices = { generation: number; selected: Target | null; saved: Connection[] };

export type NetworkStatus = {
  generation: number;
  ssh: string | null;
  confirm: Connection | null;
  network: string;
  peer: PeerStatus | null;
};

export type Role = "pending" | "member" | "admin" | "owner" | "removed";

export type Membership = {
  memberId: string;
  role: Role;
};

export type NetworkEntry = {
  name: string;
  networkId: string | null;
  peerId: string;
  state: "running" | "unresponsive" | "stopped";
};

export type Column = {
  name: string;
  type: string;
};

export type TableInfo = {
  name: string;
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
};

export type NetworkRecord = {
  version: number;
  text: string;
  signedBy: string;
  owners: string[];
  admins: string[];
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

export type DiaryEntry = {
  id: string;
  fields: Record<string, string | number> & { time: string; what: string; took_ms?: number };
};

export type RemoteCheck = {
  computer: { ssh: string; user: string; home: string; arch: string; installed: boolean };
  cores: number;
  memoryMb: number;
  storageMb: number;
  version: string;
};

export type FirstPeer = {
  computer: RemoteCheck["computer"];
  network: string;
  networkId: string;
  address: string;
  note: string;
  storage: string;
  memory: string;
  bandwidth: string;
  cores: number;
};

export type UpdateReview = {
  installed: { ssh: string; user: string; home: string; version: string; protocol: number | null; networks: NetworkEntry[] };
  proposed: string;
  protocol: number;
  blocked: string | null;
};
