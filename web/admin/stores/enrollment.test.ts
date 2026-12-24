import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { json, resetClient, serve } from '../testing';
import { useEnrollmentStore } from './enrollment';

const TOKEN = {
  id: 7,
  created_at: '2026-12-23T10:00:00Z',
  expires_at: '2026-12-24T10:00:00Z',
  used_at: null,
  frame_id: null,
};
const SECRET = 'shown-once-3333';
const CREATED = { ...TOKEN, id: 8, token: SECRET, install_command: `curl … --token ${SECRET}` };

beforeEach(() => {
  setActivePinia(createPinia());
  resetClient();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('enrollment store', () => {
  it('loads the list, and keeps it when a later load fails', async () => {
    let up = true;
    serve({
      'GET /enrollment-tokens': () => (up ? json([TOKEN]) : json({ detail: 'nope' }, 500)),
    });
    const store = useEnrollmentStore();
    await store.load();
    expect(store.tokens).toEqual([TOKEN]);
    expect(store.error).toBeNull();
    up = false;
    await store.load();
    expect(store.tokens).toEqual([TOKEN]);
    expect(store.error).toBe('nope');
  });

  it('hands the token to the caller and keeps only the row', async () => {
    const calls = serve({
      'GET /enrollment-tokens': () => json([TOKEN]),
      'POST /enrollment-tokens': () => json(CREATED, 201),
    });
    const store = useEnrollmentStore();
    await store.load();
    expect((await store.create(null)).token).toBe(SECRET);
    expect(store.tokens?.map((t) => t.id)).toEqual([8, 7]);
    expect(JSON.stringify(store.$state)).not.toContain(SECRET);
    expect(calls.at(-1)?.body).toEqual({});
  });

  it('binds a token to a frame', async () => {
    const calls = serve({ 'POST /enrollment-tokens': () => json(CREATED, 201) });
    await useEnrollmentStore().create(3);
    expect(calls[0].body).toEqual({ frame_id: 3 });
  });

  it('throws what create and revoke fail with', async () => {
    serve({
      'POST /enrollment-tokens': () => json({ detail: 'too many tokens' }, 429),
      'DELETE /enrollment-tokens/7': () => json({ detail: 'already used' }, 409),
    });
    const store = useEnrollmentStore();
    await expect(store.create(null)).rejects.toThrow('too many tokens');
    await expect(store.revoke(7)).rejects.toThrow('already used');
  });

  it('lists a new token once when a load lands while its create is still in flight', async () => {
    // #49: the server can already have the row when the list answer arrives;
    // create must not prepend it a second time.
    const row = {
      id: 8,
      created_at: TOKEN.created_at,
      expires_at: TOKEN.expires_at,
      used_at: TOKEN.used_at,
      frame_id: TOKEN.frame_id,
    };
    const waiting: (() => void)[] = [];
    serve({
      'GET /enrollment-tokens': () => json([row]),
      'POST /enrollment-tokens': () =>
        new Promise((r) => waiting.push(() => r(json(CREATED, 201)))),
    });
    const store = useEnrollmentStore();
    const creating = store.create(null);
    await store.load();
    expect(store.tokens?.map((t) => t.id)).toEqual([8]);
    waiting.shift()?.();
    await creating;
    expect(store.tokens?.map((t) => t.id)).toEqual([8]);
  });

  it('does not let a load from before a revoke bring the token back', async () => {
    let list = [TOKEN];
    const waiting: (() => void)[] = [];
    serve({
      'GET /enrollment-tokens': () => {
        const then = list;
        return new Promise((r) => waiting.push(() => r(json(then))));
      },
      'DELETE /enrollment-tokens/7': () => {
        list = [];
        return new Response(null, { status: 204 });
      },
    });
    const store = useEnrollmentStore();
    const load = store.load();
    await store.revoke(7);
    waiting.shift()?.();
    await vi.waitFor(() => expect(waiting).toHaveLength(1));
    expect(store.tokens).toBeNull();
    waiting.shift()?.();
    await load;
    expect(store.tokens).toEqual([]);
  });
});
