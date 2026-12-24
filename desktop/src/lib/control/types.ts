export type Contribution = {
  cpu_millicores: number | null;
  memory_bytes: number | null;
  disk_bytes: number | null;
  inbound_bytes_per_second: number | null;
  outbound_bytes_per_second: number | null;
  ip_country: string | null;
};

export type PeerReport = {
  peer_id: string;
  fleet_id: string;
  published: number;
  software_version?: string | null;
  connection: "direct" | "mixed" | "relayed" | null;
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
  reports: PeerReport[];
};

export type BrowserCheck = {
  version: string;
  page: string | null;
  browser: string | null;
  problem: string | null;
  checkedAt: number | null;
  sandboxBlocked: boolean;
  allowNoSandbox: boolean;
};

export type SoloImportStatus = {
  imported: number;
  total: number;
  bytesRemaining: number;
  skippedViews: string[];
  error: string | null;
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
  boardPeers: number;
  browser: BrowserCheck | null;
  softwareVersion?: string | null;
  solo?: boolean;
  soloImport?: SoloImportStatus | null;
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
  state: "running" | "unresponsive" | "incompatible" | "stopped";
  solo?: boolean;
};

export type Column = {
  name: string;
  type: string;
};

export type TableInfo = {
  name: string;
  columns: Column[];
};

export type ViewColumn = {
  name: string;
  data_type: string;
  description: string | null;
};

export type ViewInfo = {
  name: string;
  sql: string;
  description: string;
  updated_at: number;
  author: string;
  columns: ViewColumn[];
  uses: string[];
  used_by: string[];
  error: string | null;
};

export type SaveViewRequest = {
  name: string;
  sql: string;
  description: string;
  column_descriptions: Record<string, string>;
  dry_run: boolean;
  create_only?: boolean;
};

export type DeleteViewRequest = {
  name: string;
  cascade: boolean;
};

export type Value = string | number | boolean | null;

export type QueryResult = {
  indexingUncertain: boolean;
  coverage: string;
  columns: string[];
  rows: Value[][];
  elapsedMs: number;
};

export type OmniboxMode = "navigation" | "search";

export type OmniboxHit = {
  url: string;
  site: string;
  title: string | null;
  format: string;
  observedAt: string;
  captures: number;
  snippet: string | null;
};

export type OmniboxReply = {
  mode: OmniboxMode;
  targetUrl: string | null;
  results: OmniboxHit[];
  coverage: string;
  indexingUncertain: boolean;
  answered: number;
  expected: number;
  missing: string[];
  capturesReady: number;
  capturesArchived: number;
  elapsedMs: number;
};

export type Scope = { generation: number; networkId: string };

export type CrawlChoice = { pattern: string } & (
  | { kind: "page" }
  | { kind: "folder" | "host" | "site"; name: string }
);

export type BadPattern = { reason: string; fixes: string[]; hint: string | null };

export type NewCrawl = {
  pattern: string;
  from: string | null;
  limit: number | null;
};

type Crawl = {
  site: string;
  name: string;
  pattern: string | null;
  from: string | null;
  limit: number | null;
  began: string | null;
};

export type FleetCrawl = Crawl & { fleet_id: string; starter: string | null };

export type CrawlStatus = Crawl & {
  state: "Unknown" | "StillCollecting" | "LimitReached" | "Finished";
  ended: string | null;
  updated: string | null;
  partial: boolean;
  captures: number;
  ready_captures: number;
  awaiting_indexing: number;
  places: number;
  redirects: number;
  flagged: number;
  moved: string | null;
  lost: boolean;
  crawl_copies: number;
  end_note_copies: number;
  dispatchers: number;
  dispatch_answered: number;
  archive_copies: number;
  archive_fleets: number;
  archivers: number;
  archive_answered: number;
  indexers: number;
  index_answered: number;
  holders: { peer_id: string; job: "Archiver" | "Indexer" | "Both"; ready: number; archived: number }[];
  text: string;
};

export type LogLevel = "error" | "warn" | "info" | "debug" | "trace";

export type LogEntry = {
  id: string;
  fields: Record<string, string | number> & { timestamp: string; level: string; message: string; took_ms?: number };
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
export type MigratesSolo = {
  archiveFiles: number;
  archiveBytes: number;
};
export type SetupReview = {
  action: "create" | "promote" | "network" | "fleet" | "recover";
  name: string;
  fingerprint: string;
  recommended: Contribution;
  replaces: Replaces | null;
  migratesSolo?: MigratesSolo | null;
};
export type Replaces = {
  kind: "older" | "unreadable" | "peer";
  network: string | null;
  peerId: string | null;
  olderFolder: string | null;
  archiveFiles: number;
  archiveBytes: number;
  archiveFolder: string | null;
};

export type DeleteReview = Replaces & { fingerprint: string };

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

export type UpdatePhase =
  | "idle"
  | "checking"
  | "upToDate"
  | "available"
  | "staging"
  | "readyToRestart"
  | "applying"
  | "error";

export type AppUpdateStatus = {
  currentVersion: string;
  latestVersion: string | null;
  releaseUrl: string | null;
  state: UpdatePhase;
  canSelfUpdate: boolean;
  blockReason: string | null;
  error: string | null;
  triggeredByFleet: boolean;
};
export type Edit = Record<keyof Limits, "Keep" | "Recommended" | { At: number }>;
export type Operation = "Inspect" | { Rename: Profile } | { Edit: Edit };
export type FleetReply = { Details: PeerDetails } | "Unreachable" | "Rejected" | "UnsupportedProtocol" | { Failed: string };
export type RemoteAction = "start" | "stop" | "restart" | "update";
export type ClipboardStatus = { active: boolean; remainingMs: number; ttlMs: number; clearError: string | null };
export type ClearOutcome = "cleared" | "alreadyChanged" | "idle";
