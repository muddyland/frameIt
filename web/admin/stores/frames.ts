import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { DashboardSummary, Frame, Settings } from '../api/types';

const DEFAULT_REFRESH_SECONDS = 30;
/** The server's own lower bound for `dashboard_refresh_seconds`. */
const MIN_REFRESH_SECONDS = 5;
/** Without a limit, one hung request would end the polling for good. */
const POLL_TIMEOUT_MS = 15_000;

/** A change to one frame; the keys left out keep their value (`PATCH /frames/{id}`, #11). */
export interface FrameChanges {
  name?: string | null;
  rotation?: number;
  interval_seconds?: number;
  content_mode?: 'pool' | 'pinned';
  pinned_type?: 'poster' | 'trailer' | null;
  pinned_id?: number | null;
  show_now_playing?: boolean;
}

/** The frames and the dashboard summary, polled while a view that shows them is open. */
export const useFramesStore = defineStore('frames', () => {
  /** Null until the first answer. */
  const frames = ref<Frame[] | null>(null);
  const summary = ref<DashboardSummary | null>(null);
  /** The last refresh failed; `frames` and `summary` are the last good answers. */
  const error = ref<string | null>(null);
  /** When `frames` arrived (ms). Ages are shown relative to this. */
  const updatedAt = ref<number | null>(null);

  let watchers = 0;
  let running: AbortController | null = null;
  /** Refreshes are numbered in the order they start; only the newest applied number counts. */
  let seq = 0;
  /** The highest refresh number whose answer has been written to the store. */
  let applied = 0;

  async function refresh(signal?: AbortSignal) {
    const n = ++seq;
    const opts = { signal, timeoutMs: POLL_TIMEOUT_MS };
    const [f, s] = await Promise.allSettled([
      api.get<Frame[]>('/frames', opts),
      api.get<DashboardSummary>('/dashboard/summary', opts),
    ]);
    if (signal?.aborted) return;
    // A newer refresh has already answered; this one is stale and must not
    // overwrite the store (or mark stale data as fresh via `updatedAt`).
    if (n < applied) return;
    applied = n;
    if (f.status === 'fulfilled') {
      frames.value = f.value;
      updatedAt.value = Date.now();
    }
    if (s.status === 'fulfilled') summary.value = s.value;
    const failed = [f, s].find((r) => r.status === 'rejected');
    error.value = failed ? message(failed.reason) : null;
  }

  async function refreshSeconds(signal: AbortSignal): Promise<number> {
    try {
      const s = await api.get<Settings>('/settings', { signal, timeoutMs: POLL_TIMEOUT_MS });
      return Math.max(MIN_REFRESH_SECONDS, s.dashboard_refresh_seconds || DEFAULT_REFRESH_SECONDS);
    } catch {
      return DEFAULT_REFRESH_SECONDS;
    }
  }

  /** One refresh at a time: the wait starts when the previous one has finished. */
  async function poll(signal: AbortSignal) {
    const [seconds] = await Promise.all([refreshSeconds(signal), refresh(signal)]);
    while (!signal.aborted) {
      await sleep(seconds * 1000, signal);
      if (!signal.aborted) await refresh(signal);
    }
  }

  /** Starts polling; pair every call with one [`stop`]. */
  function start() {
    watchers += 1;
    if (running) return;
    // Polling is starting fresh: a previous session's error (say, "not
    // authenticated" after a sign-out) must not greet the user while the
    // first answer is still in flight.
    error.value = null;
    running = new AbortController();
    void poll(running.signal);
  }

  function stop() {
    watchers = Math.max(0, watchers - 1);
    if (watchers > 0) return;
    running?.abort();
    running = null;
  }

  // ── Mutations (#11) ──────────────────────────────────────────────────────
  // They answer with the new state, so the list is kept in step with the
  // server instead of waiting for the next poll.

  /** Patches one frame; the list takes the server's answer, status included. */
  async function patchFrame(id: number, changes: FrameChanges): Promise<Frame> {
    const updated = await api.patch<Frame>(`/frames/${id}`, changes);
    if (frames.value) {
      frames.value = frames.value.map((f) => (f.id === id ? updated : f));
    }
    return updated;
  }

  /** Deletes one frame; the list loses it once the server has. */
  async function deleteFrame(id: number): Promise<void> {
    await api.delete(`/frames/${id}`);
    if (frames.value) {
      frames.value = frames.value.filter((f) => f.id !== id);
    }
  }

  /** Asks a kiosk to show the next item or reload its content. */
  async function sendCommand(id: number, command: 'next' | 'refresh'): Promise<void> {
    await api.post(`/frames/${id}/command`, { command });
  }

  /** Puts the default settings on every frame; answers how many changed. */
  async function applyDefaults(): Promise<number> {
    const res = await api.post<{ updated: number }>('/frames/apply-defaults');
    await refresh();
    return res.updated;
  }

  return {
    frames,
    summary,
    error,
    updatedAt,
    refresh,
    start,
    stop,
    patchFrame,
    deleteFrame,
    sendCommand,
    applyDefaults,
  };
});

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener('abort', done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener('abort', done);
  });
}

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}
