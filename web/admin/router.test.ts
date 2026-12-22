import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { afterLogin } from './afterLogin';
import { api } from './api/client';
import type { Session } from './api/types';
import { FIRST_RUN, json, mountApp, resetClient, serve, SIGNED_IN, SIGNED_OUT } from './testing';

let mounted: VueWrapper | null = null;

async function open(path: string, session: Session) {
  const calls = serve({ 'GET /auth/session': () => json(session) });
  const app = await mountApp(path);
  mounted = app.wrapper;
  return { ...app, calls };
}

beforeEach(resetClient);
afterEach(() => {
  mounted?.unmount();
  mounted = null;
  vi.unstubAllGlobals();
});

describe('guards', () => {
  it.each<[string, Session, string, string]>([
    // state, session, asked for, ends up at
    ['first run', FIRST_RUN, '/', '/setup'],
    ['first run', FIRST_RUN, '/login', '/setup'],
    ['first run', FIRST_RUN, '/setup', '/setup'],
    ['signed out', SIGNED_OUT, '/', '/login'],
    ['signed out', SIGNED_OUT, '/setup', '/login'],
    ['signed out', SIGNED_OUT, '/posters', '/login?redirect=/posters'],
    ['signed out', SIGNED_OUT, '/no/such/page', '/login?redirect=/no/such/page'],
    ['signed in', SIGNED_IN, '/', '/'],
    ['signed in', SIGNED_IN, '/frames', '/frames'],
    ['signed in', SIGNED_IN, '/login', '/'],
    ['signed in', SIGNED_IN, '/login?redirect=/posters', '/posters'],
    ['signed in', SIGNED_IN, '/login?redirect=//evil.example', '/'],
    ['signed in', SIGNED_IN, '/setup', '/'],
  ])('%s', async (_state, session, path, expected) => {
    const { router } = await open(path, session);
    expect(router.currentRoute.value.fullPath, `from ${path}`).toBe(expected);
  });

  it('keeps the query of the page asked for', async () => {
    const { router } = await open('/frames?x=1', SIGNED_OUT);
    expect(router.currentRoute.value.query).toEqual({ redirect: '/frames?x=1' });
  });

  it('asks for the session once, not on every navigation', async () => {
    const { router, calls } = await open('/posters', SIGNED_IN);
    await router.push('/trailers');
    await router.push('/settings');
    expect(calls.filter((c) => c.path === '/auth/session')).toHaveLength(1);
  });

  it('shows the not-found page inside the layout', async () => {
    const { wrapper } = await open('/no/such/page', SIGNED_IN);
    expect(wrapper.text()).toContain('Not found');
    expect(wrapper.find('nav').exists()).toBe(true);
  });
});

describe('a session that ends while the app is open', () => {
  it('goes to login, says so once, and remembers the page', async () => {
    const { router, wrapper } = await open('/settings', SIGNED_IN);
    serve({ 'GET /x': () => json({ detail: 'not authenticated' }, 401) });
    await Promise.allSettled([api.get('/x'), api.get('/x')]);
    await flushPromises();
    expect(router.currentRoute.value.fullPath).toBe('/login?redirect=/settings');
    expect(wrapper.findAll('[data-test="toast"]').map((t) => t.text())).toEqual([
      'You were signed out. Sign in to continue.',
    ]);
    expect(api.csrf).toBeNull();
  });
});

describe('an unreachable server', () => {
  it('is reported, and a retry picks up where it was', async () => {
    let up = false;
    serve({
      'GET /auth/session': () =>
        up ? json(SIGNED_OUT) : new Response('<h1>Bad gateway</h1>', { status: 502 }),
    });
    const { wrapper, router } = await mountApp('/posters');
    mounted = wrapper;
    expect(wrapper.get('[data-test="unreachable"]').text()).toContain('502');
    expect(wrapper.find('nav').exists()).toBe(false);

    up = true;
    await wrapper.get('[data-test="unreachable"] button').trigger('click');
    await flushPromises();
    expect(router.currentRoute.value.fullPath).toBe('/login?redirect=/posters');
    expect(wrapper.find('[data-test="unreachable"]').exists()).toBe(false);
  });
});

describe('afterLogin', () => {
  it('accepts only paths inside the app', () => {
    expect(afterLogin('/frames?x=1#y')).toBe('/frames?x=1#y');
    for (const bad of [
      undefined,
      null,
      '',
      ['/a', '/b'],
      'frames',
      '//evil.example',
      '/\\evil.example',
      'https://evil.example',
      'javascript:alert(1)',
    ]) {
      expect(afterLogin(bad), String(bad)).toBe('/');
    }
  });
});
