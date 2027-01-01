/**
 * What the daemon answers, as in crates/heptgon-api/src/lib.rs. Times are RFC 3339 texts. The
 * compiler compares these types with answers written by Rust, see src/fixtures/index.ts.
 */

/** `GET /api/status` */
export type Status = {
  status: string;
  node: string;
  version: string;
  /** Changes when the daemon starts; then all counters start again. */
  epoch: string;
  started: string;
  /** The gateway's clock. Ages are counted from it, never from the clock of the browser. */
  now: string;
  connections: ConnectionReport[];
  sinks: SinkReport[];
};

export type ConnectionReport = {
  id: string;
  /** `disconnected`, `connecting`, `online`, `degraded`, `retrying` or `stopped` */
  state: string;
  since: string;
  /** Missing during each new attempt to connect. */
  error_code: string | null;
  points: number;
  down_since: string | null;
  reads: number;
  /** By error code; only the codes that happened. */
  read_errors: Partial<Record<string, number>>;
  samples: { good: number; uncertain: number; bad: number };
  /** Points by the quality of their last reading, all together `points`. An older daemon sends none. */
  points_now: { good: number; uncertain: number; bad: number; unread: number } | null;
};

export type SinkReport = {
  id: string;
  /** `mqtt-json` or `mqtt-sparkplug` */
  kind: string;
  connected: boolean;
  connects: number;
  published: number;
  acked: number;
  rejected: number;
  /** English text of a library; show it with `plain`. */
  last_error: string | null;
  down_since: string | null;
  queue: QueueReport;
  sparkplug?: SparkplugReport;
};

export type QueueReport = {
  depth: number;
  bytes: number;
  oldest_age_ms: number | null;
  dropped: Record<string, number>;
  corrupt_records: number;
  replaying: boolean;
  /** 0 or, from an older daemon, missing: not known. */
  max_bytes: number;
  /** As `max_bytes`. */
  max_age_s: number;
};

export type SparkplugReport = {
  bd_seq: number;
  births: number;
  rebirths_accepted: number;
  rebirths_rate_limited: number;
  rebirths_not_ready: number;
  ignored_commands: number;
  unmapped: number;
  host_online: boolean | null;
  awaiting_host: boolean;
};

/** `GET /api/config`: only what the pages use of it. */
export type Config = {
  node?: { enterprise: string; site: string };
  sinks: {
    id: string;
    /** As in the config file, for example `opcua-server`. */
    type: string;
    url: string;
    sparkplug: { primary_host_id: string | null } | null;
  }[];
  connections: {
    id: string;
    connector: string;
    /** Levels of the hierarchy, separated by `/`. */
    asset: string;
    points: { path: string; topic: string | null }[];
  }[];
};

/** `GET /api/connections/{id}/values` */
export type ConnectionValues = {
  connection: string;
  now: string;
  total: number;
  values: PointValue[];
};

export type PointValue = {
  point: string;
  topic: string;
  address: string;
  data_type: string;
  unit: string | null;
  /** Kept when the quality turns bad: then it is an old value. */
  value: string | null;
  truncated: boolean;
  value_ts: string | null;
  source_ts: string | null;
  quality: string | null;
  reason: string | null;
  read_ts: string | null;
};

/** `GET /api/events` */
export type EventPage = {
  epoch: string;
  now: string;
  oldest: number;
  events: EventRecord[];
};

export type EventRecord = {
  id: number;
  ts: string;
  kind: string;
  target: string;
  state: string | null;
  code: string | null;
};

export type Diagnostic = { path: string; line: number | null; column: number | null; message: string };
/** What a reload of a text would do. */
export type ConfigCheck = {
  diagnostics: Diagnostic[];
  refused: string | null;
  /** Refused only until heptgond restarts: it can be written now. */
  restart_only?: boolean;
  added: string[];
  removed: string[];
  restarted: string[];
  unchanged: string[];
};
export type ReloadResult = { result: 'applied' | 'unchanged' };
/** One of `GET /api/config/versions`, newest first. `ts` in seconds; an empty `user` means found on disk. */
export type Version = { id: number; ts: number; user: string; note: string; current: boolean };
/** `GET /api/config/file`. */
export type ConfigFile = {
  text: string | null;
  sha256: string | null;
  managed: boolean;
  writable: boolean;
  reason: 'not_managed' | 'missing' | 'not_regular' | 'not_utf8' | 'too_large' | 'io' | 'empty' | null;
  running: { state: 'same' | 'differs' | 'unknown'; check: ConfigCheck | null };
};

export type TestResult = { point: string; quality: string; reason: string | null; value: unknown };
export type BrowseNode = { address: string; name: string; data_type: string | null };

export type Scope = 'read' | 'propose';
export type Agent = { name: string; scope: Scope; created: string; expires: string; expired: boolean; created_by: string };
/** One of `GET /api/proposals`. `agent` and `reason` are text of an agent. */
export type Proposal = {
  id: number;
  agent: string;
  reason: string;
  created: string;
  state: 'open' | 'applied' | 'rejected';
  base_sha256: string;
  outdated: boolean;
  agent_gone: 'revoked' | 'expired' | 'creator' | 'unknown' | null;
};
export type ProposalDetail = Proposal & {
  /** Of the file as it is, to be sent back with an apply. */
  sha256: string | null;
  before: string | null;
  after: string | null;
  problem: string | null;
};

export interface Alarm {
  connection: string;
  source: string;
  condition: string | null;
  message: string;
  severity: number;
  active: boolean | null;
  acked: boolean | null;
  ts: string | null;
  ets: string;
}

/** The answer of `GET /api/update`. */
export type Update = { enabled: boolean; current: string; latest: string | null; newer: boolean; failed: boolean };
/** The answer of `GET /api/fleet`. Its texts are what gateways published. */
export type Fleet = {
  enabled: boolean;
  connected: boolean;
  gateways: {
    root: string;
    node: string;
    state: 'online' | 'offline' | 'stale' | 'unknown';
    reason: string | null;
    version: string | null;
    ts: string | null;
    connections: { id: string; state: string; error_code: string | null }[];
    standby_of: string | null;
    config_differs: string[];
  }[];
};

/** What a device says it is. `note` is the code of why it was not asked. */
export interface Identity {
  connection: string;
  vendor?: string;
  model?: string;
  firmware?: string;
  serial?: string;
  name?: string;
  note?: string;
}
