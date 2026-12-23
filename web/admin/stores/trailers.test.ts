import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Trailer, TrailerCacheStatus } from '../api/types';
import { json, resetClient, serve } from '../testing';
import { TRAILER_POLL_MS, useTrailersStore } from './trailers';

function trailer(over: Partial<Trailer> = {}): Trailer {
  return {
    id: 1,
    youtube_id: 'dQw4w9WgXcQ',
    title: 'Dune',
    active: true,
    created_at: '2026-12-01T10:00:00Z',
    cache_status: 'ready',
    cached_url: '/videos/dQw4w9WgXcQ.mp4',
    thumb_url: '/videos/dQw4w9WgXcQ.jpg',
    download_attempts: 1,
    last_error: null,
    ...over,
  };
}

const count = (calls: { path: string }[], path: string) =>
  calls.filter((c) => c.path === path).length;

const gets = (calls: { method: string; path: string }[], path: string) =>
  calls.filter((c) => c.method === 'GET' && c.path === path);

beforeEach(() => {
  setActivePinia(createPinia());
  resetClient();
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('trailers store', () => {
  it('loads the library and keeps it when a later refresh fails', async () => {
    let fail = false;
    const calls = serve({
      'GET /trailers': () =>
        fail ? json({ detail: 'boom' }, 500) : json([trailer()]),
    });
    const store = useTrailersStore();
    await store.refresh();
    expect(store.trailers).toHaveLength(1);
    expect(store.error).toBeNull();

    fail = true;
    await expect(store.refresh()).rejects.toThrow('boom');
    expect(store.trailers).toHaveLength(1);
    expect(store.error).toBe('boom');
    expect(count(calls, '/trailers')).toBe(2);
  });

  it('polls only while something is pending, downloading or unstamped', async () => {
    let current: Trailer[] = [trailer({ cache_status: 'pending' })];
    const calls = serve({ 'GET /trailers': () => json(current) });
    const store = useTrailersStore();
    await store.refresh();
    expect(gets(calls, '/trailers')).toHaveLength(1);
    store.start();

    // The first tick comes TRAILER_POLL_MS after starting, and the trailer
    // is pending, so the list refreshes.
    await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS);
    expect(gets(calls, '/trailers')).toHaveLength(2);

    // A null status (just added or cleared) counts as pending too. The store
    // polls on its own state, so this answer is what turns it pending again.
    current = [trailer({ cache_status: null })];
    await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS);
    expect(gets(calls, '/trailers')).toHaveLength(3);

    // Everything ready or failed: one more tick brings that answer, and then
    // the timer keeps ticking but sends nothing.
    current = [trailer({ cache_status: 'ready' }), trailer({ id: 2, cache_status: 'error' })];
    await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS);
    expect(gets(calls, '/trailers')).toHaveLength(4);
    for (let i = 0; i < 3; i += 1) await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS);
    expect(gets(calls, '/trailers')).toHaveLength(4);
    expect(store.needsPoll()).toBe(false);

    // New work arrives through a reload, as after an add, and the poll picks
    // the download up from there.
    current = [trailer({ id: 3, cache_status: 'downloading' })];
    await store.refresh();
    expect(gets(calls, '/trailers')).toHaveLength(5);
    await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS);
    expect(gets(calls, '/trailers')).toHaveLength(6);

    store.stop();
    await vi.advanceTimersByTimeAsync(TRAILER_POLL_MS * 3);
    expect(gets(calls, '/trailers')).toHaveLength(6);
  });

  it('adds a trailer and tells whether it was already there', async () => {
    let current: Trailer[] = [trailer()];
    const calls = serve({
      'GET /trailers': () => json(current),
      'POST /trailers': () => {
        // The server's ON CONFLICT: the video already there answers with the
        // existing row; a new one is added and answered with 201.
        const existing = current.find((t) => t.youtube_id === 'newvideo1');
        if (existing) return json(existing);
        const added = trailer({ id: 9, youtube_id: 'newvideo1', title: 'New', cache_status: 'pending', cached_url: null, thumb_url: 'https://i.ytimg.com/vi/newvideo1/mqdefault.jpg', download_attempts: 0 });
        current = [...current, added];
        return json(added, 201);
      },
    });
    const store = useTrailersStore();
    await store.refresh();

    const fresh = await store.add('https://youtu.be/newvideo1', 'New');
    expect(fresh.existed).toBe(false);
    // The reload after the add brings the pending row, so polling takes over.
    expect(store.trailers?.map((t) => t.id)).toEqual([1, 9]);
    expect(store.needsPoll()).toBe(true);

    // The same video again, as a bare id: the answer is the existing row.
    const again = await store.add('newvideo1', 'New');
    expect(again.existed).toBe(true);
    expect(store.trailers?.map((t) => t.id)).toEqual([1, 9]);
    // One initial load and one reload per add; no polling runs here.
    expect(gets(calls, '/trailers')).toHaveLength(3);

    const posts = calls.filter((c) => c.method === 'POST' && c.path === '/trailers');
    expect(posts[0]?.body).toEqual({ url_or_id: 'https://youtu.be/newvideo1', title: 'New' });
    expect(posts[1]?.body).toEqual({ url_or_id: 'newvideo1', title: 'New' });
  });

  it('patches, removes and clears the cache of one trailer', async () => {
    const calls = serve({
      'GET /trailers': () => json([trailer(), trailer({ id: 2, youtube_id: 'other', title: 'Other' })]),
      'PATCH /trailers/1': () => json(trailer({ active: false })),
      'DELETE /trailers/2': () => new Response(null, { status: 204 }),
      'DELETE /trailers/1/cache': () =>
        json(trailer({ cache_status: null, cached_url: null, download_attempts: 0, last_error: null })),
    });
    const store = useTrailersStore();
    await store.refresh();

    await store.patch(1, { active: false });
    expect(store.trailers?.find((t) => t.id === 1)?.active).toBe(false);
    expect(calls.find((c) => c.method === 'PATCH' && c.path === '/trailers/1')?.body).toEqual({ active: false });

    await store.remove(2);
    expect(store.trailers?.map((t) => t.id)).toEqual([1]);

    // Clearing resets the row and queues a new download, so it counts as pending.
    await store.clearCache(1);
    const cleared = store.trailers?.find((t) => t.id === 1);
    expect(cleared?.cache_status).toBeNull();
    expect(cleared?.download_attempts).toBe(0);
    expect(store.needsPoll()).toBe(true);
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/trailers/1/cache')).toBe(true);
  });

  it('does not let a slow refresh bring back a removed trailer', async () => {
    let release!: (r: Response) => void;
    let held = false;
    let current: Trailer[] = [trailer()];
    serve({
      'GET /trailers': () =>
        held ? new Promise<Response>((resolve) => (release = resolve)) : json(current),
      'DELETE /trailers/1': () => {
        current = [];
        return new Response(null, { status: 204 });
      },
    });
    const store = useTrailersStore();
    await store.refresh();
    held = true;
    const slow = store.refresh();
    await store.remove(1);
    // Answered before the delete, arriving after it: it claims the trailer is
    // still there. The delete marks the answer stale, and the reload that
    // follows shows the server's truth.
    held = false;
    release(json([trailer()]));
    await slow;
    expect(store.trailers).toEqual([]);
  });

  it('keeps an added trailer when another change lands while its reload is in flight', async () => {
    let current: Trailer[] = [trailer()];
    let release!: (r: Response) => void;
    let held = false;
    let reloadStarted!: () => void;
    const reloadIssued = new Promise<void>((resolve) => (reloadStarted = resolve));
    serve({
      'GET /trailers': () => {
        if (held) {
          reloadStarted();
          return new Promise<Response>((resolve) => (release = resolve));
        }
        return json(current);
      },
      'POST /trailers': () => {
        const added = trailer({
          id: 9,
          youtube_id: 'newvideo1',
          title: 'New',
          cache_status: 'pending',
          cached_url: null,
          thumb_url: 'https://i.ytimg.com/vi/newvideo1/mqdefault.jpg',
          download_attempts: 0,
        });
        current = [...current, added];
        return json(added, 201);
      },
      'PATCH /trailers/1': () => {
        current = current.map((t) => (t.id === 1 ? { ...t, active: false } : t));
        return json(current[0]);
      },
    });
    const store = useTrailersStore();
    await store.refresh();
    held = true;
    // The add's reload is in flight when a toggle lands on another row.
    const adding = store.add('newvideo1', 'New');
    await reloadIssued;
    await store.patch(1, { active: false });
    // The reload answers with both rows, but it started before the toggle, so
    // it is stale. Dropping it would leave the added row missing until a
    // manual refresh, so the store loads again instead.
    held = false;
    release(json(current));
    await adding;
    expect(store.trailers?.map((t) => t.id)).toEqual([1, 9]);
    expect(store.trailers?.find((t) => t.id === 1)?.active).toBe(false);
  });

  it('says "already there" from the 200, even when the list never loaded', async () => {
    serve({
      'GET /trailers': () => json([trailer()]),
      'POST /trailers': () => json(trailer()),
    });
    const store = useTrailersStore();
    expect((await store.add('dQw4w9WgXcQ', 'Dune')).existed).toBe(true);
  });

  it('treats a null cache status as awaiting download', () => {
    const store = useTrailersStore();
    const statuses: Array<TrailerCacheStatus | null> = [null, 'pending', 'downloading', 'ready', 'error'];
    for (const status of statuses) {
      store.trailers = [trailer({ cache_status: status })];
      expect(store.needsPoll(), String(status)).toBe(status === 'ready' || status === 'error' ? false : true);
    }
  });
});