/** Shapes of the `/api` responses the admin UI reads (Contract 2 on #1). Timestamps are RFC 3339, UTC. */

export interface User {
  /** Null for somebody from the sign-in provider: there is no account behind them. */
  id: number | null;
  username: string;
  /** Signed in through the provider, not with the password. */
  sso: boolean;
}

/** The sign-in provider's button. The link is absolute: the sign-in starts on the public address. */
export interface SsoButton {
  name: string;
  url: string;
}

/** `GET /auth/session` */
export interface Session {
  setup_required: boolean;
  user: User | null;
  csrf: string | null;
  /** Null while single sign-on is off. */
  sso: SsoButton | null;
}

/** `POST /auth/login`, `/auth/setup` and `/auth/password`: a new session. */
export interface SignedIn {
  user: User;
  csrf: string;
}

/**
 * `GET /settings`: the whole settings row. `signal_poll_seconds` is the legacy
 * "frame command poll"; v2 frames get commands over SSE, so nothing shows or
 * sends it (#13). The server answers PATCH with the same shape.
 */
export interface Settings {
  default_title_above: string;
  default_title_below: string;
  default_interval_seconds: number;
  default_rotation: number;
  default_content_mode: 'pool' | 'pinned';
  default_pinned_type: string;
  default_pinned_id: number | null;
  pool_order: 'random' | 'sequential';
  trailer_weight_percent: number | null;
  dashboard_refresh_seconds: number;
  signal_poll_seconds: number;
  log_retention_days: number | null;
  default_title_above_options: string;
  default_title_below_options: string;
  /** Whether a Now Playing webhook token exists. The token itself is never returned. */
  now_playing_token_set: boolean;
  now_playing_stale_seconds: number;
  /** Where people open FrameIT, as an origin. Empty when it isn't set. */
  public_url: string;
  oidc_enabled: boolean;
  oidc_issuer: string;
  oidc_client_id: string;
  /** Whether a client secret is stored. The secret itself is never returned. */
  oidc_client_secret_set: boolean;
  oidc_display_name: string;
  oidc_scopes: string;
  /** One entry per line. */
  oidc_allowed_users: string;
  oidc_allowed_groups: string;
}

/** `POST /settings/oidc-test` */
export interface OidcTestResult {
  ok: boolean;
  message: string;
  warnings: string[];
}

/** One row of `GET /api-tokens`. `prefix` is the first characters of the token, for display. */
export interface ApiToken {
  id: number;
  name: string;
  prefix: string;
  created_at: string;
  last_used_at: string | null;
}

/** `POST /api-tokens` answers 201 with the row plus the token, shown exactly once. */
export interface CreatedApiToken extends ApiToken {
  token: string;
}

/** What a frame showed last. */
export interface Preview {
  type: string;
  title: string | null;
  thumb_url: string | null;
  shown_at: string | null;
}

export interface FrameAgent {
  connected: boolean;
  version: string | null;
  arch: string | null;
  hostname: string | null;
  os: string | null;
  last_seen: string | null;
  update_available: boolean;
}

/** One entry of `GET /frames` (#6). */
export interface Frame {
  id: number;
  name: string | null;
  last_seen: string | null;
  rotation: number;
  interval_seconds: number;
  content_mode: 'pool' | 'pinned';
  pinned_type: 'poster' | 'trailer' | null;
  pinned_id: number | null;
  show_now_playing: boolean;
  agent: FrameAgent | null;
  preview: Preview | null;
}

export interface Activity {
  frame_name: string;
  content_type: string;
  shown_at: string | null;
  title: string | null;
  thumb_url: string | null;
}

/**
 * One row of `GET /posters` (#12). A title is `null` — use the default banner
 * rotation from the settings — or text, where `""` means deliberately blank.
 * `PATCH /posters/{id}` tells the two apart: send `null` for the default, `""`
 * for blank, and leave the key out to keep it.
 */
export interface Poster {
  id: number;
  filename: string;
  url: string;
  title_above: string | null;
  title_below: string | null;
  sort_order: number;
  active: boolean;
  created_at: string;
}

/** The download states a trailer moves through; `null` (just added or cleared) counts as pending. */
export type TrailerCacheStatus = 'pending' | 'downloading' | 'ready' | 'error';

/** One row of `GET /trailers` (#12). */
export interface Trailer {
  id: number;
  youtube_id: string;
  title: string;
  active: boolean;
  created_at: string;
  /** Null until the downloader stamps it: treat as pending. */
  cache_status: TrailerCacheStatus | null;
  /** `/videos/...` once cached, null otherwise. */
  cached_url: string | null;
  /** The local copy when ready, YouTube's thumbnail host otherwise. */
  thumb_url: string;
  download_attempts: number;
  last_error: string | null;
}

/** `GET /dashboard/summary` (#6), the legacy fields. */
export interface DashboardSummary {
  posters_active: number;
  posters_total: number;
  trailers_active: number;
  trailers_total: number;
  trailers_ready: number;
  trailers_error: number;
  tokens_unused: number;
  activity: Activity[];
}

/**
 * One row of `GET /enrollment-tokens` (#11), newest first. The token itself is
 * shown exactly once, in the `POST` answer; the server keeps only its hash.
 */
export interface EnrollmentToken {
  id: number;
  created_at: string;
  expires_at: string;
  used_at: string | null;
  /** The frame it is for (a re-enrollment), or the one it became once it was used. */
  frame_id: number | null;
}

/** `POST /enrollment-tokens` answers 201 with the row plus the command and the token. */
export interface CreatedEnrollmentToken extends EnrollmentToken {
  install_command: string;
  token: string;
}

/** `GET /agents/releases/manifest`: the agent build this server carries. */
export interface ReleaseManifest {
  /** `"unknown"` when the server has no agent build. */
  version: string;
  files: Record<string, { url: string; sha256: string; size: number }>;
}

// The agent relay's answers (#11), as frameit-proto shapes them. The relay
// wraps every one of them in `{ "result": … }`; `api/agent.ts` unwraps.

/** `system.info`. */
export interface SystemInfo {
  hostname: string;
  uptime_seconds: number;
  cpu_percent: number;
  ram_percent: number;
  disk_percent: number;
  /** °C, or null when the board has no thermal zone. */
  cpu_temp: number | null;
  version: string;
  arch: string;
  os: string;
}

/** `system.services`: whether each unit is running. */
export interface ServicesStatus {
  'frameit-agent': boolean;
  'frameit-ui': boolean;
}

/** `system.service_restart` and `wifi.connect`: what happened, and the command's output. */
export interface StepResult {
  ok: boolean;
  output: string;
}

/** `network.status`. */
export interface NetworkStatus {
  hostname: string;
  interfaces: { name: string; ip: string }[];
  ssid: string | null;
}

/** One network in range, from `wifi.scan`: signal 0–100, as nmcli reports it. */
export interface WifiNetwork {
  ssid: string;
  signal: number;
}

/** `wifi.scan`. */
export interface WifiScanResult {
  networks: WifiNetwork[];
}

/** `display.status` and `display.set`. */
export interface DisplayState {
  on: boolean;
}

/** `kiosk.reload`. */
export interface KioskReloadResult {
  ok: boolean;
}

/** `system.reboot`, and the methods that only have a message to give. */
export interface MessageResult {
  message: string;
}
