import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { Trailer, TrailerCacheStatus } from '../api/types';

/** How often the list refreshes while something is still pending or downloading. */
export const TRAILER_POLL_MS = 5_000;
const POLL_TIMEOUT_MS = 15_000;

/** `null` is the state a trailer is in just after being added or cleared: pending. */
export function isAwaitingDownload(t: Trailer): boolean {
  const status: TrailerCacheStatus | null = t.cache_status;
  return status === null || status === 'pending' || status === 'downloading';
}

/**
 * The trailer library (#12) and its downloads. While any trailer is pending
 * or downloading — `null` counts as pending — the list refreshes every
 * [`TRAILER_POLL_MS`]; when everything is ready or failed, the timer keeps
 * ticking but sends nothing until an add or a cache clear makes work again.
 */
export const useTrailersStore = defineStore('trailers', () => {
  /** Null until the first answer; kept on a failed refresh so the list survives a blip. */
  const trailers = ref<Trailer[] | null>(null);
  /** The last refresh failed; `trailers` is the last good answer. */
  const error = ref<string | null>(null);

  let watchers = 0;
  let running: AbortController | null = null;
  /** Refreshes are numbered in the order they start; only the newest applied number counts. */
  let seq = 0;
  /** The highest refresh number whose answer has been written to the store. */
  let applied = 0;
  /**
   * True once a mutation has marked in-flight refreshes stale. The stale
   * answer's reload consumes it: dropping the answer alone would lose the
   * work the refresh was meant to bring in, a row added while another change
   * landed, say.
   */
  let staleByChange = false;

  /**
   * Loads the library. A manual refresh awaits it and can catch the failure;
   * the poll loop lets [`error`] carry it to the banner.
   */
  async function refresh(signal?: AbortSignal) {
    const n = ++seq;
    try {
      const list = await api.get<Trailer[]>('/trailers', { signal, timeoutMs: POLL_TIMEOUT_MS });
      if (signal?.aborted) return;
      // A newer refresh has already answered, or a mutation landed while this
      // was in flight; this answer is older than what the store holds.
      if (n < applied) {
        await superseded(signal);
        return;
      }
      applied = n;
      trailers.value = list;
      error.value = null;
    } catch (e) {
      if (signal?.aborted) return;
      if (n < applied) {
        await superseded(signal);
        return;
      }
      applied = n;
      error.value = message(e);
      throw e;
    }
  }

  /**
   * A refresh was answered by a mutation rather than a newer refresh: load
   * again, so the list shows the mutation and the work this refresh was meant
   * to bring together. A newer refresh's answer needs no reload; it is
   * already the newest.
   */
  async function superseded(signal?: AbortSignal) {
    if (!staleByChange) return;
    staleByChange = false;
    await refresh(signal);
  }

  /**
   * Applies a row change from a mutation's answer. Refreshes already in flight
   * were answered before it, so they are marked stale: otherwise a slow poll
   * could bring back a removed trailer, or undo a toggle.
   */
  function change(edit: (list: Trailer[]) => Trailer[]) {
    applied = ++seq;
    staleByChange = true;
    if (trailers.value) trailers.value = edit(trailers.value);
  }

  /** True while any trailer still waits for its download. */
  function needsPoll(): boolean {
    return trailers.value?.some(isAwaitingDownload) ?? false;
  }

  async function loop(signal: AbortSignal) {
    while (!signal.aborted) {
      await sleep(TRAILER_POLL_MS, signal);
      if (signal.aborted) return;
      if (needsPoll()) {
        try {
          await refresh(signal);
        } catch {
          // The banner shows it; the next tick tries again.
        }
      }
    }
  }

  /** Starts polling; pair every call with one [`stop`]. */
  function start() {
    watchers += 1;
    if (running) return;
    // Polling is starting fresh: a previous session's error must not greet
    // the user while the first answer is still in flight.
    error.value = null;
    running = new AbortController();
    void loop(running.signal);
  }

  function stop() {
    watchers = Math.max(0, watchers - 1);
    if (watchers > 0) return;
    running?.abort();
    running = null;
  }

  /**
   * Adds a trailer by URL or bare id. The server answers 201 for a new one
   * and 200 with the existing row when that video is already there — the
   * status is the only reliable sign, since this list may be stale. The list
   * is then reloaded, so the new row arrives with its pending state and the
   * poll picks the download up.
   */
  async function add(urlOrId: string, title: string): Promise<{ existed: boolean }> {
    let status = 0;
    await api.post<Trailer>('/trailers', { url_or_id: urlOrId, title }, { onStatus: (s) => (status = s) });
    const existed = status === 200;
    await refresh().catch(() => {
      // The add worked; a failed reload shows in the banner and the next
      // poll fixes the list.
    });
    return { existed };
  }

  async function patch(id: number, changes: { title?: string; active?: boolean }): Promise<Trailer> {
    const updated = await api.patch<Trailer>(`/trailers/${id}`, changes);
    change((list) => list.map((t) => (t.id === id ? updated : t)));
    return updated;
  }

  async function remove(id: number) {
    await api.delete(`/trailers/${id}`);
    change((list) => list.filter((t) => t.id !== id));
  }

  /** Drops the cached files and queues a new download; the answer is the reset row. */
  async function clearCache(id: number): Promise<Trailer> {
    const updated = await api.delete<Trailer>(`/trailers/${id}/cache`);
    change((list) => list.map((t) => (t.id === id ? updated : t)));
    return updated;
  }

  return { trailers, error, refresh, needsPoll, start, stop, add, patch, remove, clearCache };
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