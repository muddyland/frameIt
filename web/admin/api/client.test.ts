import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { csrfRejected, json, resetClient, serve, SIGNED_IN, SIGNED_OUT } from '../testing';
import { api, ApiError } from './client';

async function failure(p: Promise<unknown>): Promise<ApiError> {
  const e: unknown = await p.then(
    () => null,
    (err: unknown) => err,
  );
  if (!(e instanceof ApiError)) throw new Error(`expected an ApiError, got ${String(e)}`);
  return e;
}

let unauthorized: ReturnType<typeof vi.fn<() => void>>;

beforeEach(() => {
  resetClient();
  unauthorized = vi.fn<() => void>();
  api.onUnauthorized = unauthorized;
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe('CSRF token', () => {
  it('goes on every method but GET', async () => {
    const ok = () => json({});
    const calls = serve({ 'GET /x': ok, 'POST /x': ok, 'PATCH /x': ok, 'DELETE /x': ok });
    api.csrf = 'token-1';
    await api.get('/x');
    await api.post('/x', { a: 1 });
    await api.patch('/x', { a: 1 });
    await api.delete('/x');
    expect(calls.map((c) => [c.method, c.headers['X-CSRF-Token']])).toEqual([
      ['GET', undefined],
      ['POST', 'token-1'],
      ['PATCH', 'token-1'],
      ['DELETE', 'token-1'],
    ]);
  });

  it('is refreshed and the request retried once when the server rejects it', async () => {
    const calls = serve({
      'POST /x': (c) =>
        c.headers['X-CSRF-Token'] === 'token-1' ? json({ ok: true }) : csrfRejected(),
      'GET /auth/session': () => json(SIGNED_IN),
    });
    api.csrf = 'stale';
    await expect(api.post('/x', { a: 1 })).resolves.toEqual({ ok: true });
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual([
      'POST /x',
      'GET /auth/session',
      'POST /x',
    ]);
    expect(calls[2]?.body).toEqual({ a: 1 });
  });

  it('is retried only once', async () => {
    const calls = serve({ 'POST /x': csrfRejected, 'GET /auth/session': () => json(SIGNED_IN) });
    api.csrf = 'stale';
    expect((await failure(api.post('/x'))).status).toBe(403);
    expect(calls.filter((c) => c.path === '/x')).toHaveLength(2);
  });

  it('shares one refresh between requests that fail together', async () => {
    const calls = serve({
      'POST /x': (c) => (c.headers['X-CSRF-Token'] === 'token-1' ? json({}) : csrfRejected()),
      'GET /auth/session': () => json(SIGNED_IN),
    });
    api.csrf = 'stale';
    await Promise.all([api.post('/x'), api.post('/x'), api.post('/x')]);
    expect(calls.filter((c) => c.path === '/auth/session')).toHaveLength(1);
  });

  it('leaves any other 403, and every 400, to the caller', async () => {
    const calls = serve({
      'POST /a': () => json({ detail: 'sign in with a password to change it' }, 403),
      'POST /b': () => json({ detail: 'CSRF token missing or invalid' }, 400),
    });
    api.csrf = 'token-1';
    expect((await failure(api.post('/a'))).message).toBe('sign in with a password to change it');
    expect((await failure(api.post('/b'))).status).toBe(400);
    expect(calls).toHaveLength(2);
  });

  it('reports a lost session when the refresh finds none', async () => {
    serve({
      'POST /x': (c) =>
        c.headers['X-CSRF-Token'] ? csrfRejected() : json({ detail: 'not authenticated' }, 401),
      'GET /auth/session': () => json(SIGNED_OUT),
    });
    api.csrf = 'stale';
    expect((await failure(api.post('/x'))).status).toBe(401);
    expect(unauthorized).toHaveBeenCalledOnce();
  });
});

describe('401', () => {
  const unauth = () => json({ detail: 'not authenticated' }, 401);

  it('reports a lost session', async () => {
    serve({ 'GET /x': unauth });
    expect((await failure(api.get('/x'))).status).toBe(401);
    expect(unauthorized).toHaveBeenCalledOnce();
  });

  it('is only an error for a sign-in', async () => {
    serve({ 'POST /auth/login': () => json({ detail: 'invalid username or password' }, 401) });
    const e = await failure(api.post('/auth/login', {}, { signIn: true }));
    expect(e.message).toBe('invalid username or password');
    expect(unauthorized).not.toHaveBeenCalled();
  });

  it('is retried when the session was replaced while the request was under way', async () => {
    let n = 0;
    serve({
      'GET /x': () => {
        if (n++ > 0) return json({ ok: true });
        api.csrf = 'token-2';
        return unauth();
      },
    });
    api.csrf = 'token-1';
    await expect(api.get('/x')).resolves.toEqual({ ok: true });
    expect(unauthorized).not.toHaveBeenCalled();
  });
});

describe('a 401 while the session is being replaced', () => {
  const unauth = () => json({ detail: 'not authenticated' }, 401);
  const replace = () => api.replaceSession('/auth/password', {});
  let release: (r: Response) => void;
  const held = () => new Promise<Response>((resolve) => (release = resolve));

  beforeEach(() => {
    api.csrf = 'token-1';
  });

  it('is retried with the new token, which the client itself has kept by then', async () => {
    const calls = serve({
      'POST /auth/password': held,
      'POST /x': (c) => (c.headers['X-CSRF-Token'] === 'token-2' ? json({ ok: true }) : unauth()),
    });
    const change = replace();
    const p = api.post('/x');
    await vi.waitFor(() => expect(calls).toHaveLength(2));
    release(json({ csrf: 'token-2' }));
    await expect(p).resolves.toEqual({ ok: true });
    await expect(change).resolves.toEqual({ csrf: 'token-2' });
    expect(unauthorized).not.toHaveBeenCalled();
  });

  it('waits no longer than the request may take', async () => {
    serve({ 'POST /auth/password': held, 'GET /x': unauth });
    const change = replace();
    expect(await failure(api.get('/x', { timeoutMs: 20 }))).toMatchObject({
      status: 0,
      message: 'The server took too long to answer',
    });
    expect(unauthorized).not.toHaveBeenCalled();
    release(json({ csrf: 'token-2' }));
    await change;
  });

  it('stops waiting when the caller aborts', async () => {
    const calls = serve({ 'POST /auth/password': held, 'GET /x': unauth });
    const change = replace();
    const mine = new AbortController();
    const p = api.get('/x', { signal: mine.signal });
    setTimeout(() => mine.abort(), 20);
    await expect(p).rejects.toMatchObject({ name: 'AbortError' });
    release(json({ csrf: 'token-2' }));
    await change;
    expect(calls.filter((c) => c.path === '/x')).toHaveLength(1);
    expect(unauthorized).not.toHaveBeenCalled();
  });

  it('holds nothing up once the replacement has failed', async () => {
    const calls = serve({
      'POST /auth/password': () => json({ detail: 'current password is incorrect' }, 400),
      'GET /x': unauth,
    });
    expect((await failure(replace())).status).toBe(400);
    expect((await failure(api.get('/x'))).status).toBe(401);
    expect(calls.filter((c) => c.path === '/x')).toHaveLength(1);
    expect(unauthorized).toHaveBeenCalledOnce();
  });

  it('is reported when it is the answer to the replacement itself', async () => {
    serve({ 'POST /auth/password': unauth });
    expect((await failure(replace())).status).toBe(401);
    expect(unauthorized).toHaveBeenCalledOnce();
  });

  it('does not block the token refresh the replacement is waiting for', async () => {
    serve({ 'POST /auth/password': csrfRejected, 'GET /auth/session': unauth });
    expect((await failure(replace())).status).toBe(403);
    expect(unauthorized).toHaveBeenCalledOnce();
  });
});

describe('errors', () => {
  it('carry the detail and Retry-After', async () => {
    serve({ 'POST /x': () => json({ detail: 'slow down' }, 429, { 'Retry-After': '300' }) });
    expect(await failure(api.post('/x'))).toMatchObject({
      status: 429,
      message: 'slow down',
      retryAfter: 300,
    });
  });

  it('survive a body that is not ours', async () => {
    serve({
      'GET /html': () => new Response('<h1>Bad gateway</h1>', { status: 502 }),
      'GET /list': () => json({ detail: ['odd'] }, 500),
      'GET /ok-html': () => new Response('<h1>hello</h1>', { status: 200 }),
    });
    expect((await failure(api.get('/html'))).message).toBe(
      'The server answered with an error (502)',
    );
    expect((await failure(api.get('/list'))).message).toBe(
      'The server answered with an error (500)',
    );
    expect((await failure(api.get('/ok-html'))).message).toBe(
      'The server sent an unexpected answer',
    );
  });

  it('say when the server cannot be reached', async () => {
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('Failed to fetch')));
    expect(await failure(api.get('/x'))).toMatchObject({
      status: 0,
      message: "Can't reach the server",
    });
  });

  it('tell a timeout from an abort by the caller', async () => {
    vi.stubGlobal(
      'fetch',
      (_: string, { signal }: RequestInit) =>
        new Promise((_resolve, reject) => {
          signal?.addEventListener('abort', () => reject(signal.reason as Error));
        }),
    );
    expect((await failure(api.get('/x', { timeoutMs: 10 }))).message).toBe(
      'The server took too long to answer',
    );
    const mine = new AbortController();
    const p = api.get('/x', { signal: mine.signal });
    mine.abort();
    await expect(p).rejects.toMatchObject({ name: 'AbortError' });
  });
});

describe('bodies', () => {
  it('sends FormData as it is, without a Content-Type of its own', async () => {
    const calls = serve({ 'POST /x': () => new Response(null, { status: 204 }) });
    const form = new FormData();
    form.set('title', 'Dune');
    await expect(api.post('/x', form)).resolves.toBeUndefined();
    expect(calls[0]?.body).toBe(form);
    expect(calls[0]?.headers).not.toHaveProperty('Content-Type');
  });
});

describe('streamLines', () => {
  function body(...chunks: (string | Error)[]) {
    const queue = [...chunks];
    return new ReadableStream<Uint8Array>({
      pull(c) {
        const next = queue.shift();
        if (next === undefined) c.close();
        else if (next instanceof Error) c.error(next);
        else c.enqueue(new TextEncoder().encode(next));
      },
    });
  }

  it('yields lines, with the CSRF token sent and refreshed as usual', async () => {
    const calls = serve({
      'POST /apt': (c) =>
        c.headers['X-CSRF-Token'] === 'token-1'
          ? new Response(body('Hit:1 deb', 'ian\nDone', '\n'))
          : csrfRejected(),
      'GET /auth/session': () => json(SIGNED_IN),
    });
    api.csrf = 'stale';
    const lines: string[] = [];
    for await (const l of api.streamLines('POST', '/apt')) lines.push(l);
    expect(lines).toEqual(['Hit:1 debian', 'Done']);
    expect(calls).toHaveLength(3);
  });

  it('throws when the connection breaks, after the lines that arrived', async () => {
    serve({ 'POST /apt': () => new Response(body('one\n', new TypeError('network error'))) });
    const lines: string[] = [];
    const run = async () => {
      for await (const l of api.streamLines('POST', '/apt')) lines.push(l);
    };
    expect(await failure(run())).toMatchObject({ status: 0 });
    expect(lines).toEqual(['one']);
  });

  it('throws the API error when the stream never starts', async () => {
    serve({ 'POST /apt': () => json({ detail: 'agent offline' }, 503) });
    expect(await failure(api.streamLines('POST', '/apt').next())).toMatchObject({
      status: 503,
      message: 'agent offline',
    });
  });
});
