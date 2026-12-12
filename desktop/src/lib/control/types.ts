export type PeerStatus = {
  peerId: string;
  activeCrawls: number;
};

export type Target = { ssh: string | null; network: string; data: string | null };
export type Connection = { target: Target; peerId: string };

export type Choices = { generation: number; selected: Target | null; saved: Connection[] };

export type NetworkStatus = {
  generation: number;
  ssh: string | null;
  confirm: Connection | null;
  network: string;
  peer: PeerStatus | null;
};

export type NetworkEntry = {
  name: string;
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
};

export type UpdateReview = {
  installed: { ssh: string; user: string; home: string; version: string; protocol: number | null; networks: NetworkEntry[] };
  proposed: string;
  protocol: number;
  blocked: string | null;
};
