/** Shapes of the `/api` responses the admin UI reads (Contract 2 on #1). Timestamps are RFC 3339, UTC. */

export interface User {
  id: number;
  username: string;
}

/** `GET /auth/session` */
export interface Session {
  setup_required: boolean;
  user: User | null;
  csrf: string | null;
}

/** `POST /auth/login`, `/auth/setup` and `/auth/password`: a new session. */
export interface SignedIn {
  user: User;
  csrf: string;
}

/** The part of `GET /settings` the shell needs; #13 owns the rest. */
export interface Settings {
  dashboard_refresh_seconds: number;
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
