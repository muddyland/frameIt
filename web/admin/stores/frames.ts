import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { DashboardSummary, Frame, Settings } from '../api/types';
import { sleep } from '../sleep';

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
  /** Counts the changes made here, so a refresh can tell that one happened while it ran. */
  let changes = 0;

  async function refresh(signal?: AbortSignal): Promise<void> {
    const n = ++seq;
    const before = changes;
    const opts = { signal, timeoutMs: POLL_TIMEOUT_MS };
    const [f, s] = await Promise.allSettled([
      api.get<Frame[]>('/frames', opts),
      api.get<DashboardSummary>('/dashboard/summary', opts),
    ]);
    if (signal?.aborted) return;
    // A newer refresh has already answered; this one is stale and must not
    // overwrite the store (or mark stale data as fresh via `updatedAt`).
    if (n < applied) return;
    if (before !== changes) return refresh(signal);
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

  // ── Changes (#11) ────────────────────────────────────────────────────────

  /**
   * Applies a change the server has confirmed. Refreshes already in flight may
   * have been answered before it, so they ask again (see `refresh`): a slow
   * poll must not bring a deleted frame back.
   */
  function change(edit: (list: Frame[]) => Frame[]) {
    changes += 1;
    if (frames.value) frames.value = edit(frames.value);
  }

  /** Changes one frame; the list takes the server's answer. */
  async function patchFrame(id: number, changed: FrameChanges): Promise<Frame> {
    const updated = await api.patch<Frame>(`/frames/${id}`, changed);
    change((list) => list.map((f) => (f.id === id ? updated : f)));
    return updated;
  }

  async function deleteFrame(id: number): Promise<void> {
    await api.delete(`/frames/${id}`);
    change((list) => list.filter((f) => f.id !== id));
  }

  /** Puts the default settings on every frame; answers how many there are. */
  async function applyDefaults(): Promise<number> {
    const { updated } = await api.post<{ updated: number }>('/frames/apply-defaults');
    changes += 1;
    await refresh();
    return updated;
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
    applyDefaults,
  };
});

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}
