/** `/api/kiosk/{id}/...` (Contract 2), as the server's `kiosk.rs` answers it. */

export interface KioskConfig {
  rotation: number;
  interval_seconds: number;
  /** `true` when the server doesn't know. */
  display_on: boolean;
}

export interface Poster {
  type: 'poster';
  url: string;
  title_above: string;
  title_below: string;
}

export interface Trailer {
  type: 'trailer';
  youtube_id: string;
  title: string;
  /** `null` until the server has downloaded it: then it plays from YouTube. */
  cached_url: string | null;
}

export interface NowPlaying {
  type: 'now_playing';
  state: 'playing' | 'paused';
  /** `null`: the player has no artwork for this. */
  url: string | null;
  title: string;
  artist: string;
}

export interface Empty {
  type: 'empty';
}

export type Item = Poster | Trailer | NowPlaying | Empty;

export type KioskEvent =
  | { type: 'command'; command: 'next' | 'refresh' }
  | { type: 'config' }
  | { type: 'now_playing' }
  | { type: 'display'; on: boolean };

/** The server itself said no: `401` for the token or session, `404` for a frame that is gone. */
export class Refused extends Error {
  constructor(readonly status: 401 | 404) {
    super(`the server answered ${status}`);
  }
}

/** A request that takes longer has failed. Without a limit, one lost packet could stop the page. */
const TIMEOUT_MS = 15_000;

export interface KioskApi {
  config(signal: AbortSignal): Promise<KioskConfig>;
  next(signal: AbortSignal): Promise<Item>;
  eventsUrl: string;
}

export function kioskApi(frameId: number, token: string | null): KioskApi {
  const base = `/api/kiosk/${frameId}`;

  async function get<T>(path: string, signal: AbortSignal): Promise<T> {
    const ctrl = new AbortController();
    const abort = () => ctrl.abort();
    const timer = setTimeout(abort, TIMEOUT_MS);
    signal.addEventListener('abort', abort);
    try {
      const res = await fetch(base + path, {
        // Without a token the browser's admin session decides (a preview).
        headers: token ? { 'X-Frame-Token': token } : {},
        cache: 'no-store',
        signal: ctrl.signal,
      });
      if (res.ok) return (await res.json()) as T;
      // Only the server's own JSON answer counts. A reverse proxy says 404 as
      // well, in its own words, while the server behind it restarts.
      const ours = res.headers.get('Content-Type')?.startsWith('application/json');
      if (ours && (res.status === 401 || res.status === 404)) throw new Refused(res.status);
      throw new Error(`${path} answered ${res.status}`);
    } finally {
      clearTimeout(timer);
      signal.removeEventListener('abort', abort);
    }
  }

  return {
    config: (signal) => get('/config', signal),
    next: (signal) => get('/next', signal),
    // EventSource can't send headers, so here the token has to be in the URL.
    eventsUrl: `${base}/events${token ? `?t=${encodeURIComponent(token)}` : ''}`,
  };
}
