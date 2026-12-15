export type Offer = {
  offered_roles: string[];
  cpu_millicores: number | null;
  memory_bytes: number | null;
  disk_bytes: number | null;
  inbound_bytes_per_second: number | null;
  outbound_bytes_per_second: number | null;
  ip_country: string | null;
};

export type PeerStatus = {
  networkId: string;
  fleetId: string;
  fleetIds: Record<string, string>;
  removed: string[];
  offer: Offer;
  neighbours: Record<string, Offer | null>;
  peerId: string;
  activeCrawls: number;
};

export type Target = { ssh: string | null; data: string | null };
export type Connection = { target: Target; peerId: string };

export type Choices = { generation: number; selected: Target | null; saved: Connection[] };

export type NetworkStatus = {
  generation: number;
  ssh: string | null;
  confirm: Connection | null;
  network: string;
  peer: PeerStatus | null;
};

export type PeerEntry = {
  networkId: string;
  name: string | null;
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
  coverage: string;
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

export type LogEntry = {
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
};

export type UpdateReview = {
  installed: { ssh: string; user: string; home: string; version: string; protocol: number | null; peer: PeerEntry | null };
  proposed: string;
  protocol: number;
  blocked: string | null;
};
