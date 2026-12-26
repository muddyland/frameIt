import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { api } from './api/client';
import { useSessionStore } from './stores/session';
import {
  FIRST_RUN,
  json,
  mountApp,
  resetClient,
  serve,
  SIGNED_IN,
  SIGNED_OUT,
  type Handler,
} from './testing';

let wrapper: VueWrapper;

async function open(path: string, handlers: Record<string, Handler>) {
  const calls = serve(handlers);
  const app = await mountApp(path);
  wrapper = app.wrapper;
  return { calls, router: app.router };
}

async function submit(values: Record<string, string>, formSelector = 'form') {
  for (const [name, value] of Object.entries(values)) {
    await wrapper.get(`input[name="${name}"]`).setValue(value);
  }
  await wrapper.get(formSelector).trigger('submit');
  await flushPromises();
}

const alertText = () => wrapper.get('[role="alert"]').text();
const answer = { user: { id: 1, username: 'muddy' }, csrf: 'token-2' };

beforeEach(resetClient);
afterEach(() => {
  wrapper.unmount();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('login', () => {
  const form = { username: 'muddy', password: 'correct horse' };

  it('signs in, keeps the new CSRF token and opens the page asked for', async () => {
    const { calls, router } = await open('/posters', {
      'GET /auth/session': () => json(SIGNED_OUT),
      'POST /auth/login': () => json(answer),
    });
    await submit(form);
    expect(calls.find((c) => c.path === '/auth/login')?.body).toEqual(form);
    expect(router.currentRoute.value.fullPath).toBe('/posters');
    expect(api.csrf).toBe('token-2');
  });

  it('shows a wrong password on the form and stays there', async () => {
    const { router } = await open('/login', {
      'GET /auth/session': () => json(SIGNED_OUT),
      'POST /auth/login': () => json({ detail: 'invalid username or password' }, 401),
    });
    await submit(form);
    expect(alertText()).toBe('Invalid username or password.');
    expect(router.currentRoute.value.fullPath).toBe('/login');
    expect(wrapper.find('[data-test="toast"]').exists()).toBe(false);
    expect(wrapper.get<HTMLInputElement>('input[name="password"]').element.value).toBe('');
  });

  it('counts down a lockout, then lets you try again', async () => {
    const { calls } = await open('/login', {
      'GET /auth/session': () => json(SIGNED_OUT),
      'POST /auth/login': () => json({ detail: 'too many' }, 429, { 'Retry-After': '61' }),
    });
    vi.useFakeTimers();
    await wrapper.get('input[name="username"]').setValue('muddy');
    await wrapper.get('input[name="password"]').setValue('nope');
    await wrapper.get('form').trigger('submit');
    await vi.advanceTimersByTimeAsync(0);
    expect(alertText()).toBe('Too many failed attempts. Try again in 1:01.');
    await vi.advanceTimersByTimeAsync(2000);
    expect(alertText()).toContain('0:59');

    const button = wrapper.get<HTMLButtonElement>('button[type="submit"]');
    expect(button.element.disabled).toBe(true);
    await wrapper.get('form').trigger('submit');
    expect(calls.filter((c) => c.path === '/auth/login')).toHaveLength(1);

    await vi.advanceTimersByTimeAsync(59_000);
    expect(button.element.disabled).toBe(false);
    expect(wrapper.find('[role="alert"]').exists()).toBe(false);
  });
});

describe('login with the sign-in provider', () => {
  const sso = { name: 'Home', url: 'https://frames.example.com/api/auth/oidc/start' };

  async function login(path: string, over: object = { sso }) {
    await open(path, { 'GET /auth/session': () => json({ ...SIGNED_OUT, ...over }) });
  }

  it('has no button while it is off', async () => {
    await login('/login', {});
    expect(wrapper.find('[data-test="sso"]').exists()).toBe(false);
  });

  it('starts on the public address, in this tab, with the page asked for', async () => {
    await login('/settings#sso');
    const button = wrapper.get('[data-test="sso"]');
    expect(button.text()).toBe('Sign in with Home');
    expect(button.attributes('href')).toBe(`${sso.url}?next=%2Fsettings%23sso`);
    expect(button.attributes('target')).toBeUndefined();
    // The password form is still there.
    expect(wrapper.find('input[name="password"]').exists()).toBe(true);
  });

  it('does not pass on an address outside the app', async () => {
    await login('/login?redirect=//evil.example');
    expect(wrapper.get('[data-test="sso"]').attributes('href')).toBe(`${sso.url}?next=%2F`);
  });

  it.each([
    ['denied', "You're not allowed to sign in here"],
    ['expired', 'took too long'],
    ['provider', 'The password still works.'],
    ['failed', "That sign-in didn't work."],
    ['constructor', "That sign-in didn't work."],
  ])('says why it did not work: %s', async (code, text) => {
    await login(`/login?error=${code}`);
    expect(alertText()).toContain(text);
  });

  it('shows who is signed in, and whose password the dialog changes', async () => {
    const { calls } = await open('/posters', {
      'GET /auth/session': () => json({ ...SIGNED_IN, user: { id: null, username: 'Ann', sso: true }, sso }),
      'GET /posters': () => json([]),
      'GET /trailers': () => json([]),
    });
    expect(wrapper.get('.username').text()).toBe('Ann');
    await wrapper.get('[data-test="change-password"]').trigger('click');
    expect(wrapper.get('[data-test="local-account"]').text()).toContain('local administrator account');
    expect(wrapper.find('dialog input[name="username"]').exists()).toBe(false);
    expect(calls.some((c) => c.path === '/auth/password')).toBe(false);
  });
});

describe('setup', () => {
  const form = { username: 'muddy', password: 'long enough', confirm: 'long enough' };

  it('creates the admin and opens the dashboard', async () => {
    const { calls, router } = await open('/', {
      'GET /auth/session': () => json(FIRST_RUN),
      'POST /auth/setup': () => json(answer, 201),
    });
    await submit(form);
    expect(calls.find((c) => c.path === '/auth/setup')?.body).toEqual(form);
    expect(router.currentRoute.value.fullPath).toBe('/');
  });

  it('does not send passwords that differ', async () => {
    const { calls } = await open('/', { 'GET /auth/session': () => json(FIRST_RUN) });
    await submit({ ...form, confirm: 'something else' });
    expect(wrapper.text()).toContain('The passwords do not match.');
    expect(calls.some((c) => c.path === '/auth/setup')).toBe(false);
  });

  it('goes to login when someone else finished it first', async () => {
    const { router } = await open('/', {
      'GET /auth/session': () => json(FIRST_RUN),
      'POST /auth/setup': () => json({ detail: 'already set up' }, 409),
    });
    await submit(form);
    expect(router.currentRoute.value.name).toBe('login');
  });
});

describe('the account menu', () => {
  // The route now renders the real page, so its list loads here too.
  const base: Record<string, Handler> = {
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /posters': () => json([]),
    'GET /trailers': () => json([]),
  };

  it('shows who is signed in and the server version', async () => {
    await open('/posters', {
      ...base,
      'GET /healthz': () => json({ ok: true, api: 2, version: '2.0.0-dev+abc1234' }),
    });
    expect(wrapper.get('.username').text()).toBe('muddy');
    expect(wrapper.get('[data-test="version"]').text()).toBe('Server 2.0.0-dev+abc1234');
  });

  it('signs out', async () => {
    const { router } = await open('/posters', {
      ...base,
      'POST /auth/logout': () => json({ ok: true }),
    });
    await wrapper.get('[data-test="sign-out"]').trigger('click');
    await flushPromises();
    expect(router.currentRoute.value.fullPath).toBe('/login');
    expect(api.csrf).toBeNull();
  });

  it('does not pretend to have signed out when the server failed to', async () => {
    const { router } = await open('/posters', {
      ...base,
      'POST /auth/logout': () => json({ detail: 'internal server error' }, 500),
    });
    await wrapper.get('[data-test="sign-out"]').trigger('click');
    await flushPromises();
    expect(router.currentRoute.value.fullPath).toBe('/posters');
    expect(wrapper.get('[data-test="toast"]').text()).toBe('internal server error');
  });

  it('changes the password and carries on with the new session', async () => {
    let good = false;
    const { calls } = await open('/posters', {
      ...base,
      'POST /auth/password': () =>
        good ? json(answer) : json({ detail: 'current password is incorrect' }, 400),
    });
    await wrapper.get('[data-test="change-password"]').trigger('click');
    const form = { current: 'old password', new: 'new password', confirm: 'new password' };
    // The posters page behind the dialog has its own form; this one is the
    // dialog's.
    await submit(form, 'dialog form');
    expect(alertText()).toBe('Current password is incorrect.');
    expect(api.csrf).toBe('token-1');

    good = true;
    await submit(form, 'dialog form');
    const sent = calls.filter((c) => c.path === '/auth/password');
    expect(sent[1]?.body).toEqual({ current: 'old password', new: 'new password' });
    expect(sent[1]?.headers['X-CSRF-Token']).toBe('token-1');
    expect(api.csrf).toBe('token-2');
    // The dialog is gone; the posters page behind it keeps its own upload form.
    expect(wrapper.find('input[name="current"]').exists()).toBe(false);
    expect(wrapper.get('[data-test="toast"]').text()).toContain('Password changed');
  });
});

/** The server ends the old session before the browser has the new one, so a poll can fail in between. */
describe('a request that gets its 401 before the password change is answered', () => {
  const unauth = () => json({ detail: 'not authenticated' }, 401);

  /** `/posters` with `/x` already refused and the password answer still held back. */
  async function crossing(x: Handler) {
    let release!: (r: Response) => void;
    const { calls, router } = await open('/posters', {
      'GET /auth/session': () => json(SIGNED_IN),
      'POST /auth/password': () => new Promise<Response>((resolve) => (release = resolve)),
      'GET /x': x,
    });
    const change = useSessionStore().changePassword('old password', 'new password');
    const poll = api.get('/x');
    // The tests await these after the release; until then a rejection is not unhandled.
    change.catch(() => {});
    poll.catch(() => {});
    await flushPromises();
    expect(calls.filter((c) => c.path === '/x')).toHaveLength(1);
    return { calls, router, change, poll, release };
  }

  it('is sent again on the new session, and the user stays where they were', async () => {
    let n = 0;
    const t = await crossing(() => (n++ === 0 ? unauth() : json({ ok: true })));
    t.release(json(answer));
    await t.change;
    await flushPromises();
    expect(t.router.currentRoute.value.fullPath).toBe('/posters');
    expect(wrapper.find('[data-test="toast"]').exists()).toBe(false);
    expect(api.csrf).toBe('token-2');
    expect(useSessionStore().user?.username).toBe('muddy');
    await expect(t.poll).resolves.toEqual({ ok: true });
  });

  it('still leads to login when the password change fails', async () => {
    const t = await crossing(unauth);
    t.release(json({ detail: 'current password is incorrect' }, 400));
    await expect(t.change).rejects.toMatchObject({ status: 400 });
    await expect(t.poll).rejects.toMatchObject({ status: 401 });
    await flushPromises();
    expect(t.calls.filter((c) => c.path === '/x')).toHaveLength(1);
    expect(t.router.currentRoute.value.fullPath).toBe('/login?redirect=/posters');
    expect(wrapper.get('[data-test="toast"]').text()).toContain('You were signed out');
    expect(api.csrf).toBeNull();
  });
});
