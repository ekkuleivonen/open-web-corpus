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
  renders_pages?: boolean;
  lock_reason?: LockReason | null;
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

export type LockReason =
  | "noInternet"
  | "sandboxBlocked"
  | "wrongClock"
  | "removedFromNetwork"
  | "browserBroken";

export type PeerLock = {
  reason: LockReason;
  title: string;
  advice: string;
  detail?: string | null;
};

export type BrowserCheck = {
  clockProblem?: string | null;
  version: string;
  page: string | null;
  browser: string | null;
  problem: string | null;
  checkedAt: number | null;
  sandboxBlocked: boolean;
  allowNoSandbox: boolean;
  lock?: PeerLock | null;
};

export type MoveStatus = {
  imported: number;
  total: number;
  bytesRemaining: number;
  error: string | null;
};

export type FetchMemory = {
  neededBytes: number;
  availableBytes: number;
  enough: boolean;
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
  waiting: string | null;
  browser: BrowserCheck | null;
  lock?: PeerLock | null;
  fetchMemory?: FetchMemory | null;
  softwareVersion?: string | null;
  solo?: boolean;
  canRename?: boolean;
  moving?: MoveStatus | null;
};

export type Target = { ssh: string | null; data: string | null };
export type Connection = { target: Target; peerId: string; pending?: Pending; name?: string };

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

export type CrawlStatus = {
  site: string;
  name: string;
  pattern: string;
  from: string;
  limit: number;
  began: string;
  state: "collecting" | "waiting" | "limit_reached" | "finished" | "gone";
  reason: string | null;
  ended: string | null;
  updated: string;
  last_known: boolean;
  ready_last_known: boolean;
  captures: number;
  ready_captures: number;
  places: number;
  redirects: number;
  flagged: number;
  moved: string | null;
  lost: boolean;
  text: string;
};

export type LogLevel = "error" | "warn" | "info" | "debug" | "trace";

export type LogEntry = {
  id: string;
  fields: Record<string, string | number> & { timestamp: string; level: string; message: string; took_ms?: number };
};

export type UpdateReview = {
  installed: { ssh: string; data: string; boot: string; user: string; home: string; version: string; protocol: number | null; peer: PeerEntry | null };
  proposed: string;
  protocol: number;
  blocked: string | null;
};

export type Limits = Partial<Pick<Contribution, "cpu_millicores" | "memory_bytes" | "disk_bytes">>;
export type SetupInput = {
  source: { create: string } | "solo" | { paste: string } | { file: string };
};
export type Moves = {
  archiveFiles: number;
  archiveBytes: number;
};
export type SetupReview = {
  action: "create" | "solo" | "promote" | "network" | "fleet" | "recover" | "contacts";
  name: string;
  fingerprint: string;
  recommended: Contribution;
  replaces: Replaces | null;
  moves?: Moves | null;
};
export type Replaces = {
  kind: "older" | "unreadable" | "peer";
  network: string | null;
  peerId: string | null;
  olderFolder: string | null;
  archiveFiles: number;
  archiveBytes: number;
  archiveFolder: string | null;
  removed?: boolean;
};

export type DeleteReview = Replaces & { fingerprint: string; interrupted?: string | null };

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
  | "checkFailed"
  | "updateFailed"
  | "reopenNeeded";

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
export type Pending = "move" | "remove";
export type SignIn =
  | { state: "ready" }
  | { state: "trust"; key: string }
  | { state: "password"; wrong: boolean }
  | { state: "passphrase"; wrong: boolean };
export type ComputerReview = {
  suggestedName?: string;
  networkName?: string;
  discard?: boolean;
  computer: { ssh: string; hostname: string; installed: boolean };
  cores: number;
  storageMb: number;
  preparation: "install" | "update" | "ready";
  peer: PeerEntry | null;
  direction: "already" | "here" | "there" | "ask";
};
