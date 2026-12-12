export type PeerStatus = {
  peerId: string;
  activeCrawls: number;
};

export type NetworkStatus = {
  network: string;
  peer: PeerStatus | null;
};

export type NetworkEntry = {
  name: string;
  selected: boolean;
  peer: "running" | "unresponsive" | "stopped";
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
