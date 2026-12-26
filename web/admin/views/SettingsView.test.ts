import { flushPromises, type DOMWrapper, type VueWrapper } from '@vue/test-utils';
import type { Router } from 'vue-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ApiToken, Poster, Settings, Trailer } from '../api/types';
import { json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';

const NOW = Date.parse('2026-12-22T08:00:00Z');
// Two different, recognisable fakes that appear nowhere in the page copy, so
// finding either one after its dialog closed means the page kept it.
const NP_TOKEN = 'np-webhook-shown-once-1111';
const API_TOKEN = 'api-admin-shown-once-2222';

function settings(over: Partial<Settings> = {}): Settings {
  return {
    default_title_above: '',
    default_title_below: '',
    default_interval_seconds: 300,
    default_rotation: 0,
    default_content_mode: 'pool',
    default_pinned_type: '',
    default_pinned_id: null,
    pool_order: 'random',
    trailer_weight_percent: null,
    dashboard_refresh_seconds: 30,
    signal_poll_seconds: 1,
    log_retention_days: null,
    default_title_above_options: 'Now Playing\nComing Soon',
    default_title_below_options: '',
    now_playing_token_set: false,
    now_playing_stale_seconds: 120,
    public_url: '',
    oidc_enabled: false,
    oidc_issuer: '',
    oidc_client_id: '',
    oidc_client_secret_set: false,
    oidc_display_name: 'SSO',
    oidc_scopes: 'openid email profile',
    oidc_allowed_users: '',
    oidc_allowed_groups: '',
    ...over,
  };
}

const TOKENS: ApiToken[] = [
  {
    id: 1,
    name: 'Home Assistant',
    prefix: 'fit_ha1234',
    created_at: '2026-12-01T10:00:00Z',
    last_used_at: '2026-12-22T07:30:00Z',
  },
  {
    id: 2,
    name: 'Kitchen script',
    prefix: 'fit_kit987',
    created_at: '2026-12-10T10:00:00Z',
    last_used_at: null,
  },
];

let wrapper: VueWrapper;
let router: Router;

async function open(over: Record<string, Handler> = {}, current: Settings = settings(), hash = '') {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /settings': () => json(current),
    'GET /api-tokens': () => json(TOKENS),
    ...over,
  });
  const app = await mountApp(`/settings${hash}`);
  wrapper = app.wrapper;
  router = app.router;
  return calls;
}

/** The dialogs that are open right now; the page carries several closed ones. */
function openDialogs(): DOMWrapper<HTMLDialogElement>[] {
  return wrapper.findAll('dialog').filter((d) => (d.element as HTMLDialogElement).open);
}

function openDialog(): DOMWrapper<HTMLDialogElement> {
  const [dialog] = openDialogs();
  if (!dialog) throw new Error('no dialog is open');
  return dialog;
}

/** Every key and value the page persisted in either storage. */
function storedText(): string {
  const parts: string[] = [];
  for (const store of [window.localStorage, window.sessionStorage]) {
    for (let i = 0; i < store.length; i += 1) {
      const key = store.key(i);
      if (key !== null) parts.push(key, store.getItem(key) ?? '');
    }
  }
  return parts.join('\n');
}

/**
 * A shown-once secret is forgotten when its dialog closes: no `secret-value`
 * left in the DOM, no dialog open, and the value in neither storage nor the
 * route — the description claims none of those ever sees it. `wrapper.text()`
 * proves nothing here: the token is an input's `value`, which text() never
 * includes, so a `not.toContain` on it cannot fail.
 */
function expectForgotten(token: string) {
  expect(wrapper.find('[data-test="secret-value"]').exists()).toBe(false);
  expect(openDialogs()).toHaveLength(0);
  expect(storedText()).not.toContain(token);
  expect(router.currentRoute.value.fullPath).not.toContain(token);
}

const value = (sel: string) => (wrapper.get(sel).element as HTMLInputElement | HTMLTextAreaElement).value;

beforeEach(() => {
  resetClient();
  vi.spyOn(Date, 'now').mockReturnValue(NOW);
});
afterEach(() => {
  wrapper.unmount();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('settings page', () => {
  it('shows the stored settings, the webhook and the tokens', async () => {
    await open();
    expect(value('[data-test="interval"]')).toBe('300');
    expect(value('[data-test="rotation"]')).toBe('0');
    expect(value('[data-test="title-above"]')).toBe('Now Playing\nComing Soon');
    expect(value('[data-test="refresh"]')).toBe('30');
    expect(value('[data-test="retention"]')).toBe('');
    expect(value('[data-test="stale"]')).toBe('120');
    expect((wrapper.get('[data-test="pool-random"]').element as HTMLInputElement).checked).toBe(true);
    expect((wrapper.get('[data-test="custom-weight"] input').element as HTMLInputElement).checked).toBe(false);
    expect(wrapper.text()).toContain('Trailers appear proportionally');

    expect(value('[data-test="webhook-url"]')).toMatch(/\/api\/now-playing$/);
    expect(wrapper.get('[data-test="token-status"]').text()).toContain('No token yet');

    const rows = wrapper.findAll('[data-test="token-row"]');
    expect(rows).toHaveLength(2);
    expect(rows[0].text()).toContain('Home Assistant');
    expect(rows[0].text()).toContain('fit_ha1234…');
    expect(rows[0].text()).toContain('last used 30m ago');
    expect(rows[1].text()).toContain('never used');
  });

  it('shows the single titles and saves them trimmed when changed', async () => {
    // Different values above and below: if one input were bound to the
    // other's form field, it would show the wrong value and the PATCH
    // would carry the wrong key.
    const calls = await open(
      { 'PATCH /settings': () => json(settings({ default_title_above: 'Now Playing', default_title_below: 'In Cinemas' })) },
      settings({ default_title_above: 'Now Playing', default_title_below: 'Coming Soon' }),
    );
    expect(value('[data-test="title-above-single"]')).toBe('Now Playing');
    expect(value('[data-test="title-below-single"]')).toBe('Coming Soon');
    await wrapper.get('[data-test="title-below-single"]').setValue('  In Cinemas  ');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    const patch = calls.find((c) => c.method === 'PATCH');
    expect(patch?.body).toEqual({ default_title_below: 'In Cinemas' });
    expect(value('[data-test="title-below-single"]')).toBe('In Cinemas');
  });

  it('keeps the poster text fields out of the new-frame defaults card', async () => {
    // The defaults card says its fields apply when a frame registers; the
    // poster texts are read again on every cycle instead, so they live in
    // their own card. `get` throws when a field is gone, so the check
    // cannot pass by the fields having been deleted outright.
    await open();
    for (const name of ['title-above-single', 'title-above', 'title-below-single', 'title-below']) {
      const field = wrapper.get(`[data-test="${name}"]`);
      expect(field.element.closest('section[aria-labelledby="defaults"]')).toBeNull();
    }
  });

  it('keeps the content mode and pinned item with the new-frame defaults', async () => {
    // A frame copies these when it registers (enrollment.rs), unlike the
    // poster texts, so they belong under the defaults card's note.
    await open({}, settings({ default_content_mode: 'pinned', default_pinned_type: 'poster' }));
    for (const name of ['content-mode', 'pinned-type', 'pinned-id']) {
      const field = wrapper.get(`[data-test="${name}"]`);
      expect(field.element.closest('section')?.getAttribute('aria-labelledby')).toBe('defaults');
    }
  });

  it('says when a token is already set', async () => {
    await open({}, settings({ now_playing_token_set: true }));
    expect(wrapper.get('[data-test="token-status"]').text()).toContain('A token is set');
  });

  it('says so when the settings cannot be loaded', async () => {
    await open({ 'GET /settings': () => json({ detail: 'boom' }, 500) });
    expect(wrapper.get('[data-test="load-error"]').text()).toContain('boom');
  });

  it('blocks the save while a field is out of range, and sends nothing', async () => {
    const calls = await open({ 'PATCH /settings': () => json(settings()) });
    await wrapper.get('[data-test="interval"]').setValue('5');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(wrapper.text()).toContain('between 10 and 86400');
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);

    // Fixing the field clears its error, without another save.
    await wrapper.get('[data-test="interval"]').setValue('300');
    await flushPromises();
    expect(wrapper.text()).not.toContain('between 10 and 86400');

    await wrapper.get('[data-test="custom-weight"] input').setValue(true);
    await wrapper.get('[data-test="weight"]').setValue('150');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(wrapper.text()).toContain('between 0 and 100');

    await wrapper.get('[data-test="retention"]').setValue('0');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(wrapper.text()).toContain('between 1 and 3650');
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
  });

  it('shows one section at a time, and the one in the address first', async () => {
    const visible = () =>
      wrapper.findAll('section').filter((s) => s.isVisible()).map((s) => s.attributes('aria-labelledby'));
    await open({}, settings(), '#api-tokens');
    expect(visible()).toEqual(['api-tokens']);
    expect(wrapper.get('[data-test="save"]').isVisible()).toBe(false);
    await wrapper.get('[data-test="section-content"]').trigger('click');
    await flushPromises();
    expect(router.currentRoute.value.hash).toBe('#content');
    expect(visible()).toEqual(['poster-text', 'pool']);
    expect(wrapper.get('[data-test="save"]').isVisible()).toBe(true);
    expect(wrapper.get('[aria-current="page"][data-test^="section-"]').text()).toBe('Content');
  });

  it('keeps an edit across sections without asking, and offers to save it everywhere', async () => {
    const asked = vi.fn(() => true);
    vi.stubGlobal('confirm', asked);
    await open();
    expect(wrapper.find('[data-test="unsaved"]').exists()).toBe(false);
    await wrapper.get('[data-test="interval"]').setValue('600');
    await wrapper.get('[data-test="section-api-tokens"]').trigger('click');
    await flushPromises();
    expect(asked).not.toHaveBeenCalled();
    expect(value('[data-test="interval"]')).toBe('600');
    expect(wrapper.get('[data-test="unsaved"]').isVisible()).toBe(true);
    expect(wrapper.get('[data-test="save"]').isVisible()).toBe(true);
  });

  it('goes to the section with the error when a save is refused', async () => {
    await open();
    await wrapper.get('[data-test="stale"]').setValue('5');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(router.currentRoute.value.hash).toBe('#now-playing');
    expect(wrapper.get('[data-test="stale"]').isVisible()).toBe(true);
    expect(wrapper.get('[data-test="section-now-playing"]').text()).toContain('has an error');
  });

  it('saves only what changed, and refreshes from the answer', async () => {
    const calls = await open({ 'PATCH /settings': () => json(settings({ default_interval_seconds: 600 })) });
    await wrapper.get('[data-test="interval"]').setValue('600');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    const patch = calls.find((c) => c.method === 'PATCH');
    expect(patch?.body).toEqual({ default_interval_seconds: 600 });
    expect(wrapper.text()).toContain('Settings saved.');
    expect(value('[data-test="interval"]')).toBe('600');
  });

  it('says so when there is nothing to save', async () => {
    const calls = await open();
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    expect(wrapper.text()).toContain('Nothing to save.');
  });

  it('regenerates the Now Playing token behind a confirmation, shows it once, and forgets it', async () => {
    const calls = await open({ 'POST /settings/now-playing-token': () => json({ token: NP_TOKEN }) });
    await wrapper.get('[data-test="regenerate-token"]').trigger('click');
    await flushPromises();

    const ask = openDialog();
    expect(ask.text()).toContain('Regenerate the Now Playing token?');
    expect(ask.text()).toContain('Home Assistant will stop working');

    await ask.get('[data-test="confirm"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'POST' && c.path === '/settings/now-playing-token'),
    ).toBe(true);

    const secret = openDialog();
    expect(secret.text()).toContain('New Now Playing token');
    expect(value('[data-test="secret-value"]')).toBe(NP_TOKEN);
    expect(wrapper.get('[data-test="token-status"]').text()).toContain('A token is set');

    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    await secret.get('[data-test="copy-secret"]').trigger('click');
    await flushPromises();
    expect(writeText).toHaveBeenCalledWith(NP_TOKEN);
    expect(wrapper.text()).toContain('Token copied');

    await secret.get('[data-test="secret-done"]').trigger('click');
    await flushPromises();
    expectForgotten(NP_TOKEN);
  });

  it('leaves the token alone when the confirmation is cancelled', async () => {
    const calls = await open({ 'POST /settings/now-playing-token': () => json({ token: NP_TOKEN }) });
    await wrapper.get('[data-test="regenerate-token"]').trigger('click');
    await flushPromises();
    const ask = openDialog();
    const cancel = ask.findAll('button').find((b) => b.text() === 'Cancel');
    await cancel?.trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'POST')).toBe(false);
    // The token was never generated: nothing to forget, and no dialog left.
    expect(wrapper.find('[data-test="secret-value"]').exists()).toBe(false);
    expect(openDialogs()).toHaveLength(0);
  });

  it('creates an API token, shows it once, and clears the name', async () => {
    const calls = await open({
      'POST /api-tokens': (call) =>
        json(
          {
            id: 3,
            name: (call.body as { name: string }).name,
            prefix: 'fit_new123',
            created_at: '2026-12-22T08:00:00Z',
            last_used_at: null,
            token: API_TOKEN,
          },
          201,
        ),
    });

    await wrapper.get('[data-test="create-token"]').trigger('click');
    await flushPromises();
    expect(wrapper.text()).toContain('Give the token a name.');
    expect(calls.some((c) => c.method === 'POST' && c.path === '/api-tokens')).toBe(false);

    await wrapper.get('[data-test="token-name"]').setValue('CI script');
    await wrapper.get('[data-test="create-token"]').trigger('click');
    await flushPromises();

    const secret = openDialog();
    expect(secret.text()).toContain('CI script');
    expect(value('[data-test="secret-value"]')).toBe(API_TOKEN);
    const rows = wrapper.findAll('[data-test="token-row"]');
    expect(rows).toHaveLength(3);
    expect(rows[0].text()).toContain('CI script');
    expect(rows[0].text()).toContain('fit_new123…');
    expect(value('[data-test="token-name"]')).toBe('');

    await secret.get('[data-test="secret-done"]').trigger('click');
    await flushPromises();
    expectForgotten(API_TOKEN);
  });

  it('creates the token on Enter in the name field instead of saving the settings', async () => {
    const calls = await open({
      'POST /api-tokens': (call) =>
        json(
          {
            id: 3,
            name: (call.body as { name: string }).name,
            prefix: 'fit_new123',
            created_at: '2026-12-22T08:00:00Z',
            last_used_at: null,
            token: API_TOKEN,
          },
          201,
        ),
    });
    await wrapper.get('[data-test="interval"]').setValue('600');
    await wrapper.get('[data-test="token-name"]').setValue('CI script');
    // A real keypress event, so the test can check the default was prevented:
    // that is what stops the form's implicit submission to "Save settings".
    const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    wrapper.get('[data-test="token-name"]').element.dispatchEvent(enter);
    await flushPromises();
    expect(enter.defaultPrevented).toBe(true);
    expect(calls.some((c) => c.method === 'POST' && c.path === '/api-tokens')).toBe(true);
    // …so the edited interval is not saved along the way.
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
  });

  it('ignores a second Enter while a token is being created', async () => {
    let release: ((response: Response) => void) | undefined;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    const calls = await open({ 'POST /api-tokens': () => gate });
    await wrapper.get('[data-test="token-name"]').setValue('CI script');
    const name = wrapper.get('[data-test="token-name"]');
    await name.trigger('keydown', { key: 'Enter' });
    await name.trigger('keydown', { key: 'Enter' });
    expect(calls.filter((c) => c.method === 'POST')).toHaveLength(1);
    release?.(
      json(
        { id: 3, name: 'CI script', prefix: 'fit_new123', created_at: '2026-12-22T08:00:00Z', last_used_at: null, token: API_TOKEN },
        201,
      ),
    );
    await flushPromises();
  });

  it('revokes an API token after confirming', async () => {
    const calls = await open({ 'DELETE /api-tokens/2': () => json({ ok: true }) });
    const rows = wrapper.findAll('[data-test="token-row"]');
    await rows[1].get('[data-test="revoke-token"]').trigger('click');
    await flushPromises();

    const ask = openDialog();
    expect(ask.text()).toContain('Revoke “Kitchen script”?');
    const revoke = ask.findAll('button').find((b) => b.text() === 'Revoke');
    await revoke?.trigger('click');
    await flushPromises();

    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/api-tokens/2')).toBe(true);
    expect(wrapper.findAll('[data-test="token-row"]')).toHaveLength(1);
    expect(wrapper.text()).toContain('Token revoked.');
  });

  it('warns before leaving the page with unsaved changes', async () => {
    await open();
    await wrapper.get('[data-test="interval"]').setValue('600');
    const dirty = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(dirty);
    expect(dirty.defaultPrevented).toBe(true);
  });

  it('warns for an edit too broken to be part of the PATCH', async () => {
    await open();
    // A cleared number field is left out of `changesFrom`, but it is still an edit.
    await wrapper.get('[data-test="interval"]').setValue('');
    const event = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });

  it('does not warn when there is nothing unsaved', async () => {
    await open({ 'PATCH /settings': () => json(settings({ default_interval_seconds: 600 })) });
    const clean = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(clean);
    expect(clean.defaultPrevented).toBe(false);
    await wrapper.get('[data-test="interval"]').setValue('600');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    const afterSave = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(afterSave);
    expect(afterSave.defaultPrevented).toBe(false);
  });

  it('asks before navigating away with unsaved changes', async () => {
    await open();
    await wrapper.get('[data-test="interval"]').setValue('600');
    // happy-dom ships no window.confirm; the guard calls it, so stand in for
    // it on the same window object the component sees.
    const confirmSpy = vi.fn(() => false);
    const originalConfirm = window.confirm;
    window.confirm = confirmSpy;
    try {
      await router.push('/posters');
      expect(router.currentRoute.value.path).toBe('/settings');
      confirmSpy.mockReturnValue(true);
      await router.push('/posters');
      expect(router.currentRoute.value.path).toBe('/posters');
    } finally {
      window.confirm = originalConfirm;
    }
  });

  it('does not hold a signed-out user on the page over unsaved changes', async () => {
    await open({ 'PATCH /settings': () => json({ detail: 'not signed in' }, 401) });
    await wrapper.get('[data-test="interval"]').setValue('600');
    const confirmSpy = vi.fn(() => false);
    const originalConfirm = window.confirm;
    window.confirm = confirmSpy;
    try {
      // The 401 expires the session and the client sends the user to sign in.
      await wrapper.get('[data-test="save"]').trigger('click');
      await flushPromises();
      expect(confirmSpy).not.toHaveBeenCalled();
      expect(router.currentRoute.value.path).toBe('/login');
    } finally {
      window.confirm = originalConfirm;
    }
  });

  it('reuses the shared form for the password', async () => {
    await open();
    await wrapper.get('[data-test="open-password"]').trigger('click');
    await flushPromises();
    const dialog = openDialog();
    expect(dialog.text()).toContain('Current password');
    expect(dialog.findAll('input[type="password"]')).toHaveLength(3);
  });
});

describe('content mode and pinned item', () => {
  const POSTERS: Poster[] = [
    {
      id: 1,
      filename: 'dune.jpg',
      url: '/images/dune.jpg',
      title_above: 'Dune',
      title_below: null,
      sort_order: 0,
      active: true,
      created_at: '2026-12-01T10:00:00Z',
    },
    {
      // Inactive: the picker lists only what the rotation may actually show.
      id: 2,
      filename: 'blank.jpg',
      url: '/images/blank.jpg',
      title_above: null,
      title_below: '',
      sort_order: 1,
      active: false,
      created_at: '2026-12-02T10:00:00Z',
    },
  ];
  const TRAILERS: Trailer[] = [
    {
      id: 7,
      youtube_id: 'other00000',
      title: 'Alien',
      active: true,
      created_at: '2026-12-03T10:00:00Z',
      cache_status: 'ready',
      cached_url: '/videos/other00000.mp4',
      thumb_url: '/videos/other00000.jpg',
      download_attempts: 1,
      last_error: null,
    },
  ];

  function library(): Record<string, Handler> {
    return {
      'GET /posters': () => json(POSTERS),
      'GET /trailers': () => json(TRAILERS),
    };
  }

  const optionsOf = (selector: string) =>
    wrapper.get(selector).findAll('option').map((o) => o.text());
  const valueOf = (selector: string) =>
    (wrapper.get(selector).element as HTMLSelectElement).value;

  it('hides the pinned section while the mode is pool', async () => {
    await open(library());
    expect(valueOf('[data-test="content-mode"]')).toBe('pool');
    expect(wrapper.find('[data-test="pinned-type"]').exists()).toBe(false);
    expect(wrapper.find('[data-test="pinned-id"]').exists()).toBe(false);
  });

  it('lists the active items and saves the pinned choice', async () => {
    const calls = await open({
      ...library(),
      'PATCH /settings': (call) => json({ ...settings(), ...(call.body as object) }),
    });
    await wrapper.get('[data-test="content-mode"]').setValue('pinned');
    await flushPromises();
    expect(optionsOf('[data-test="pinned-type"]')).toEqual(['— choose —', 'Poster', 'Trailer']);

    await wrapper.get('[data-test="pinned-type"]').setValue('poster');
    // Only the active poster is listed, under its banner text.
    expect(optionsOf('[data-test="pinned-id"]')).toEqual(['— select —', 'Dune']);

    await wrapper.get('[data-test="pinned-id"]').setValue('1');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    const patch = calls.find((c) => c.method === 'PATCH');
    expect(patch?.body).toEqual({
      default_content_mode: 'pinned',
      default_pinned_type: 'poster',
      default_pinned_id: 1,
    });
  });

  it('switches the item list with the type, and resets the chosen item', async () => {
    await open(library());
    await wrapper.get('[data-test="content-mode"]').setValue('pinned');
    await wrapper.get('[data-test="pinned-type"]').setValue('poster');
    await wrapper.get('[data-test="pinned-id"]').setValue('1');
    expect(valueOf('[data-test="pinned-id"]')).toBe('1');

    // Items are numbered per type, so the choice goes with the type change.
    await wrapper.get('[data-test="pinned-type"]').setValue('trailer');
    expect(optionsOf('[data-test="pinned-id"]')).toEqual(['— select —', 'Alien']);
    expect(valueOf('[data-test="pinned-id"]')).toBe('');
  });

  it('names a saved item that is no longer active instead of showing nothing', async () => {
    await open(
      library(),
      settings({ default_content_mode: 'pinned', default_pinned_type: 'poster', default_pinned_id: 2 }),
    );
    expect(optionsOf('[data-test="pinned-id"]')).toEqual(['— select —', 'Dune', 'blank.jpg (inactive)']);
    expect(valueOf('[data-test="pinned-id"]')).toBe('2');
  });

  it('names a saved item that was deleted', async () => {
    await open(
      library(),
      settings({ default_content_mode: 'pinned', default_pinned_type: 'trailer', default_pinned_id: 99 }),
    );
    expect(optionsOf('[data-test="pinned-id"]')).toEqual(['— select —', 'Alien', '#99 (removed)']);
  });

  it('refuses to save a pinned mode without a choice', async () => {
    const calls = await open({
      ...library(),
      'PATCH /settings': () => json(settings()),
    });
    await wrapper.get('[data-test="content-mode"]').setValue('pinned');
    await wrapper.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    const typeField = wrapper.get('[data-test="pinned-type"]').element.parentElement?.textContent ?? '';
    expect(typeField).toContain('Pick what to pin');
    const itemField = wrapper.get('[data-test="pinned-id"]').element.parentElement?.textContent ?? '';
    expect(itemField).toContain('Pick the item to pin');
  });
});

describe('single sign-on', () => {
  const on: Partial<Settings> = {
    public_url: 'https://frames.example.com',
    oidc_enabled: true,
    oidc_issuer: 'https://auth.example.com',
    oidc_client_id: 'frameit',
    oidc_client_secret_set: true,
    oidc_allowed_users: 'user-1',
  };
  const field = (name: string) => wrapper.get(`[data-test="${name}"]`);

  async function save() {
    await field('save').trigger('click');
    await flushPromises();
  }

  it('is a section of its own, off, and says when nobody may sign in', async () => {
    await open({}, settings(), '#sso');
    expect(field('section-sso').text()).toBe('Single sign-on');
    expect(field('sso-enabled').isVisible()).toBe(true);
    expect((field('sso-enabled').get('input').element as HTMLInputElement).checked).toBe(false);
    expect(wrapper.find('[data-test="sso-nobody"]').exists()).toBe(false);
    await field('sso-enabled').get('input').setValue(true);
    expect(field('sso-nobody').text()).toContain('Nobody can sign in');
    await field('sso-groups').setValue('admins');
    expect(wrapper.find('[data-test="sso-nobody"]').exists()).toBe(false);
  });

  it('is not saved half configured, and leads to the section', async () => {
    const calls = await open({ 'PATCH /settings': () => json(settings()) });
    await field('sso-enabled').get('input').setValue(true);
    await save();
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    expect(router.currentRoute.value.hash).toBe('#sso');
    expect(wrapper.text()).toContain('Required for single sign-on.');
  });

  it('shows the redirect URL of the public URL, not of the address in use', async () => {
    await open({}, settings(), '#sso');
    expect(value('[data-test="sso-redirect"]')).toBe('');
    expect(field('sso-redirect-copy').attributes('disabled')).toBeDefined();
    await field('public-url').setValue('https://frames.example.com/');
    expect(value('[data-test="sso-redirect"]')).toBe('https://frames.example.com/api/auth/oidc/callback');
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    await field('sso-redirect-copy').trigger('click');
    expect(writeText).toHaveBeenCalledWith('https://frames.example.com/api/auth/oidc/callback');
  });

  it('sends a new secret once and forgets it', async () => {
    const calls = await open({ 'PATCH /settings': () => json(settings(on)) }, settings(on), '#sso');
    expect(wrapper.text()).toContain('A secret is stored, and is never shown.');
    expect(value('[data-test="sso-secret"]')).toBe('');
    expect(field('sso-secret').attributes('type')).toBe('password');
    await field('sso-secret').setValue('hunter2');
    await save();
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({ oidc_client_secret: 'hunter2' });
    expect(value('[data-test="sso-secret"]')).toBe('');
  });

  it('tests the values in the form, and drops a result they have outgrown', async () => {
    const answers = [
      { ok: true, message: 'Found the provider and 1 signing key.', warnings: ["The provider doesn't list these scopes: groups."] },
      { ok: false, message: 'it answered 404', warnings: [] },
    ];
    const calls = await open({ 'POST /settings/oidc-test': () => json(answers.shift()) }, settings(), '#sso');
    expect(field('sso-test').attributes('disabled')).toBeDefined();
    await field('sso-issuer').setValue(' https://auth.example.com ');
    await field('sso-test').trigger('click');
    await flushPromises();
    expect(calls.find((c) => c.path === '/settings/oidc-test')?.body).toEqual({
      issuer: 'https://auth.example.com',
      scopes: 'openid email profile',
    });
    expect(field('sso-test-result').text()).toContain('Found the provider');
    expect(field('sso-test-result').text()).toContain('groups');

    await field('sso-issuer').setValue('https://other.example.com');
    expect(field('sso-test-result').text()).not.toContain('Found');
    await field('sso-test').trigger('click');
    await flushPromises();
    expect(field('sso-test-result').text()).toBe('it answered 404');
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
  });

  it('leads to the sign-in page when the change ended the own session', async () => {
    let session: unknown = { ...SIGNED_IN, user: { id: null, username: 'Ann', sso: true } };
    await open(
      {
        'GET /auth/session': () => json(session),
        'PATCH /settings': () => {
          session = { ...SIGNED_IN, user: null, csrf: null };
          return json(settings({ ...on, oidc_allowed_users: 'somebody-else' }));
        },
      },
      settings(on),
      '#sso',
    );
    await field('sso-users').setValue('somebody-else');
    await save();
    expect(router.currentRoute.value.name).toBe('login');
  });
});
