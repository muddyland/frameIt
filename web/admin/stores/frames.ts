import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { DashboardSummary, Frame, Settings } from '../api/types';

const DEFAULT_REFRESH_SECONDS = 30;
/** The server's own lower bound for `dashboard_refresh_seconds`. */
const MIN_REFRESH_SECONDS = 5;
/** Without a limit, one hung request would end the polling for good. */
const POLL_TIMEOUT_MS = 15_000;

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

  async function refresh(signal?: AbortSignal) {
    const opts = { signal, timeoutMs: POLL_TIMEOUT_MS };
    const [f, s] = await Promise.allSettled([
      api.get<Frame[]>('/frames', opts),
      api.get<DashboardSummary>('/dashboard/summary', opts),
    ]);
    if (signal?.aborted) return;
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
    running = new AbortController();
    void poll(running.signal);
  }

  function stop() {
    watchers = Math.max(0, watchers - 1);
    if (watchers > 0) return;
    running?.abort();
    running = null;
  }

  return { frames, summary, error, updatedAt, refresh, start, stop };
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
