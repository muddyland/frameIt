import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { frame, json, resetClient, serve, type Handler } from '../testing';
import { useFramesStore } from './frames';

const SUMMARY = {
  posters_active: 1,
  posters_total: 1,
  trailers_active: 0,
  trailers_total: 0,
  trailers_ready: 0,
  trailers_error: 0,
  tokens_unused: 0,
  activity: [],
};

function handlers(over: Record<string, Handler> = {}): Record<string, Handler> {
  return {
    'GET /settings': () => json({ dashboard_refresh_seconds: 20 }),
    'GET /frames': () => json([frame()]),
    'GET /dashboard/summary': () => json(SUMMARY),
    ...over,
  };
}

const count = (calls: { path: string }[], path: string) =>
  calls.filter((c) => c.path === path).length;

beforeEach(() => {
  setActivePinia(createPinia());
  resetClient();
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('frames store', () => {
  it('polls every dashboard_refresh_seconds until the last view stops it', async () => {
    const calls = serve(handlers());
    const store = useFramesStore();
    store.start();
    store.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(store.frames).toHaveLength(1);
    expect(store.summary?.posters_active).toBe(1);
    expect(count(calls, '/dashboard/summary')).toBe(1);

    await vi.advanceTimersByTimeAsync(19_000);
    expect(count(calls, '/dashboard/summary')).toBe(1);
    await vi.advanceTimersByTimeAsync(1_000);
    expect(count(calls, '/dashboard/summary')).toBe(2);

    store.stop();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(count(calls, '/dashboard/summary')).toBe(3);
    store.stop();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(count(calls, '/dashboard/summary')).toBe(3);
  });

  it('falls back to 30 s without settings', async () => {
    const calls = serve(handlers({ 'GET /settings': () => json({ detail: 'x' }, 500) }));
    const store = useFramesStore();
    store.start();
    await vi.advanceTimersByTimeAsync(29_000);
    expect(count(calls, '/frames')).toBe(1);
    await vi.advanceTimersByTimeAsync(1_000);
    expect(count(calls, '/frames')).toBe(2);
    store.stop();
  });

  it('never polls faster than every 5 s', async () => {
    const calls = serve(
      handlers({ 'GET /settings': () => json({ dashboard_refresh_seconds: 1 }) }),
    );
    const store = useFramesStore();
    store.start();
    await vi.advanceTimersByTimeAsync(4_000);
    expect(count(calls, '/frames')).toBe(1);
    store.stop();
  });

  it('does not start a refresh while one is still running', async () => {
    let release: (r: Response) => void = () => {};
    const calls = serve(
      handlers({
        'GET /frames': () =>
          new Promise<Response>((r) => {
            release = r;
          }),
      }),
    );
    const store = useFramesStore();
    store.start();
    await vi.advanceTimersByTimeAsync(100_000);
    expect(count(calls, '/frames')).toBe(1);
    release(json([]));
    await vi.advanceTimersByTimeAsync(20_000);
    expect(count(calls, '/frames')).toBe(2);
    store.stop();
  });

  it('keeps the last good answer when a refresh fails', async () => {
    serve(handlers());
    const store = useFramesStore();
    await store.refresh();
    serve(handlers({ 'GET /frames': () => json({ detail: 'internal server error' }, 500) }));
    await store.refresh();
    expect(store.frames).toHaveLength(1);
    expect(store.error).toBe('internal server error');
    serve(handlers());
    await store.refresh();
    expect(store.error).toBeNull();
  });

  it('shows the frames even when only the summary fails', async () => {
    serve(handlers({ 'GET /dashboard/summary': () => json({ detail: 'nope' }, 500) }));
    const store = useFramesStore();
    await store.refresh();
    expect(store.frames).toHaveLength(1);
    expect(store.summary).toBeNull();
    expect(store.error).toBe('nope');
  });

  it('ignores an older refresh whose answer arrives after a newer one', async () => {
    const held: Array<(r: Response) => void> = [];
    serve(
      handlers({
        'GET /frames': () =>
          new Promise<Response>((r) => {
            held.push(r);
          }),
      }),
    );
    const store = useFramesStore();
    const first = store.refresh();
    const second = store.refresh();
    // The newer refresh answers first; the older one must not overwrite it.
    held[1](json([frame({ name: 'newer' })]));
    await second;
    const at = store.updatedAt;
    // The clock has to move: under fake timers a stale answer that re-stamped
    // `updatedAt` would set it to the same value and pass either way.
    vi.advanceTimersByTime(1_000);
    held[0](json([frame({ name: 'older' })]));
    await first;
    expect(store.frames?.[0].name).toBe('newer');
    expect(store.updatedAt).toBe(at);
  });

  it('keeps a manual refresh when the newer poll was aborted', async () => {
    const held: Array<(r: Response) => void> = [];
    serve(
      handlers({
        'GET /frames': () =>
          new Promise<Response>((r) => {
            held.push(r);
          }),
      }),
    );
    const store = useFramesStore();
    // A manual refresh (no signal) overlaps a poll that `stop()` aborts while
    // its answer is still in flight. The aborted poll must not count as
    // applied, or the manual refresh — which started earlier — is dropped as
    // stale and the dashboard keeps waiting on a refresh nobody will answer.
    const manual = store.refresh();
    store.start();
    store.stop();
    held[1](json([frame({ name: 'poll' })]));
    await vi.advanceTimersByTimeAsync(0);
    held[0](json([frame({ name: 'manual' })]));
    await manual;
    expect(store.frames?.[0].name).toBe('manual');
  });

  it('clears a stale error when polling starts', async () => {
    let release: (r: Response) => void = () => {};
    serve(
      handlers({
        'GET /dashboard/summary': () => json({ detail: 'not authenticated' }, 401),
      }),
    );
    const store = useFramesStore();
    await store.refresh();
    expect(store.error).toBe('not authenticated');
    store.stop();
    // Signing in again: a new polling session must not greet the user with
    // the old session's error while its first answer is still in flight.
    serve(
      handlers({
        'GET /frames': () =>
          new Promise<Response>((r) => {
            release = r;
          }),
      }),
    );
    store.start();
    expect(store.error).toBeNull();
    release(json([frame()]));
    await vi.advanceTimersByTimeAsync(0);
    expect(store.frames).toHaveLength(1);
    expect(store.error).toBeNull();
    store.stop();
  });

  it('does not let an older failed refresh overwrite a newer good one', async () => {
    const held: Array<{ resolve: (r: Response) => void; reject: (e: unknown) => void }> = [];
    serve(
      handlers({
        'GET /frames': () =>
          new Promise<Response>((resolve, reject) => {
            held.push({ resolve, reject });
          }),
      }),
    );
    const store = useFramesStore();
    const first = store.refresh();
    const second = store.refresh();
    held[1].resolve(json([frame({ name: 'newer' })]));
    await second;
    expect(store.error).toBeNull();
    // The older refresh fails afterwards; its error must not surface.
    held[0].reject(new Error('boom'));
    await first;
    expect(store.frames?.[0].name).toBe('newer');
    expect(store.error).toBeNull();
  });

  it('does not let a poll from before a delete bring the frame back', async () => {
    let list = [frame(), frame({ id: 2 })];
    const waiting: (() => void)[] = [];
    serve(
      handlers({
        'GET /frames': () => {
          const then = list;
          return new Promise<Response>((r) => waiting.push(() => r(json(then))));
        },
        'DELETE /frames/1': () => {
          list = [frame({ id: 2 })];
          return new Response(null, { status: 204 });
        },
      }),
    );
    const store = useFramesStore();
    const first = store.refresh();
    waiting.shift()?.();
    await first;

    const poll = store.refresh();
    await store.deleteFrame(1);
    expect(store.frames?.map((f) => f.id)).toEqual([2]);
    waiting.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(store.frames?.map((f) => f.id)).toEqual([2]);
    waiting.shift()?.();
    await poll;
    expect(store.frames?.map((f) => f.id)).toEqual([2]);
  });

  it("puts the server's answer to a change in the list", async () => {
    const calls = serve(
      handlers({ 'PATCH /frames/1': () => json(frame({ name: 'From the server' })) }),
    );
    const store = useFramesStore();
    await store.refresh();
    await store.patchFrame(1, { name: 'Typed' });
    expect(calls.at(-1)?.body).toEqual({ name: 'Typed' });
    expect(store.frames?.[0].name).toBe('From the server');
  });
});
