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

beforeEach(() => {
  setActivePinia(createPinia());
  resetClient();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('enrollment store', () => {
  it('loads the token list as the server lists it', async () => {
    serve({ 'GET /enrollment-tokens': () => json([TOKEN]) });
    const store = useEnrollmentStore();
    await store.load();
    expect(store.tokens).toEqual([TOKEN]);
    expect(store.error).toBeNull();
  });

  it('keeps a failed load for the page to show', async () => {
    serve({ 'GET /enrollment-tokens': () => json({ detail: 'nope' }, 500) });
    const store = useEnrollmentStore();
    await store.load();
    expect(store.tokens).toBeNull();
    expect(store.error).toBe('nope');
  });

  it('creates a token bound to a frame, and answers with it', async () => {
    const calls = serve({
      'POST /enrollment-tokens': () =>
        json({ ...TOKEN, token: 'abc123', install_command: 'curl … | bash' }, 201),
    });
    const store = useEnrollmentStore();
    const created = await store.create(3);
    expect(created.token).toBe('abc123');
    expect(created.install_command).toContain('bash');
    expect(calls[0].body).toEqual({ frame_id: 3 });
  });

  it('creates an unbound token with an empty body', async () => {
    const calls = serve({
      'POST /enrollment-tokens': () =>
        json({ ...TOKEN, token: 'x', install_command: 'y' }, 201),
    });
    const store = useEnrollmentStore();
    await store.create();
    expect(calls[0].body).toEqual({});
  });

  it('puts a created token at the top of the list', async () => {
    serve({
      'GET /enrollment-tokens': () => json([TOKEN]),
      'POST /enrollment-tokens': () =>
        json({ ...TOKEN, id: 8, token: 't', install_command: 'c' }, 201),
    });
    const store = useEnrollmentStore();
    await store.load();
    await store.create();
    expect(store.tokens?.map((t) => t.id)).toEqual([8, 7]);
  });

  it('revokes a token and drops it from the list', async () => {
    const calls = serve({
      'GET /enrollment-tokens': () => json([TOKEN]),
      'DELETE /enrollment-tokens/7': () => new Response(null, { status: 204 }),
    });
    const store = useEnrollmentStore();
    await store.load();
    await store.revoke(7);
    expect(
      calls.some((c) => c.method === 'DELETE' && c.path === '/enrollment-tokens/7'),
    ).toBe(true);
    expect(store.tokens).toEqual([]);
  });

  it('throws when create fails, for the dialog to word', async () => {
    serve({ 'POST /enrollment-tokens': () => json({ detail: 'rate limited' }, 429) });
    const store = useEnrollmentStore();
    await expect(store.create()).rejects.toThrow('rate limited');
  });
});