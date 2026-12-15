export type Contribution = {
  roles: string[];
  cpu_millicores: number | null;
  memory_bytes: number | null;
  disk_bytes: number | null;
  inbound_bytes_per_second: number | null;
  outbound_bytes_per_second: number | null;
  ip_country: string | null;
};

export type ContributionReport = {
  peer_id: string;
  fleet_id: string;
  published: number;
  contribution: Contribution;
  usage: {
    cpu: { elapsed_ms: number; cpu_ms: number; contributed_millicore_ms: number } | null;
    memory: { elapsed_ms: number; resident_bytes: number; contributed_bytes: number } | null;
    stored_bytes: number;
  };
};

export type NetworkView = {
  connected_peer: string;
  neighbours: boolean;
  catching_up: boolean;
  reports: ContributionReport[];
};

export type PeerStatus = {
  networkId: string;
  fleetId: string;
  fleetIds: Record<string, string>;
  removed: string[];
  contribution: Contribution;
  neighbours: Record<string, Contribution | null>;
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
  incompleteSummaries: boolean;
  indexingUncertain: boolean;
  coverage: string;
  columns: string[];
  rows: Value[][];
  elapsedMs: number;
};

export type Scope = { generation: number; networkId: string };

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
  computer: { ssh: string; user: string; home: string; arch: string; boot: string; installed: boolean };
  cores: number;
  memoryMb: number;
  storageMb: number;
  version: string;
  recommended: Contribution | null;
};

export type FirstPeer = {
  computer: RemoteCheck["computer"];
  name: string;
  limits: Limits;
};

export type UpdateReview = {
  installed: { ssh: string; data: string; boot: string; user: string; home: string; version: string; protocol: number | null; peer: PeerEntry | null };
  proposed: string;
  protocol: number;
  blocked: string | null;
};

export type Limits = Partial<Pick<Contribution, "cpu_millicores" | "memory_bytes" | "disk_bytes">>;
export type SetupInput = {
  source: { create: string } | { paste: string } | { file: string };
  recovery?: string;
};
export type SetupReview = {
  action: "create" | "network" | "fleet" | "recover";
  name: string;
  fingerprint: string;
  recommended: Contribution;
};

export type Member = Scope & { fleetId: string; peerId: string };
export type PeerIcon = "Laptop" | "Desktop" | "Server" | "Cloud VM" | "Other";
export type Profile = { name: string; icon: PeerIcon };
export type Amounts = Required<Limits>;
export type PeerDetails = {
  peerId: string;
  version: string;
  profile: Profile;
  capacity: Amounts;
  available: Amounts;
  storedBytes: number;
  limits: Amounts | null;
  recommended: Contribution;
  contribution: Contribution;
  activeCrawls: number;
  patterns: string[];
  logs: string[] | null;
};
export type Edit = Record<keyof Limits, "Keep" | "Recommended" | { At: number }>;
export type Operation = "Inspect" | { Rename: Profile } | { Edit: Edit };
export type FleetReply = { Details: PeerDetails } | "Unreachable" | "Rejected" | "UnsupportedProtocol" | { Failed: string };
export type RemoteAction = "start" | "stop" | "restart" | "update";
