import { flushPromises, type DOMWrapper, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ApiToken, Settings } from '../api/types';
import { json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';

const NOW = Date.parse('2026-12-22T08:00:00Z');
// Distinctive on purpose: the page copy contains the literal "Bearer ***",
// so a short placeholder would make the not-to-contain assertions match it.
const NP_TOKEN = '***';
const API_TOKEN = '***';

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

async function open(over: Record<string, Handler> = {}, current: Settings = settings()) {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /settings': () => json(current),
    'GET /api-tokens': () => json(TOKENS),
    ...over,
  });
  wrapper = (await mountApp('/settings')).wrapper;
  return calls;
}

/** The dialog that is open right now; the page carries several closed ones. */
function openDialog(): DOMWrapper<HTMLDialogElement> {
  const dialog = wrapper.findAll('dialog').find((d) => (d.element as HTMLDialogElement).open);
  if (!dialog) throw new Error('no dialog is open');
  return dialog;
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
    expect(wrapper.text()).not.toContain(NP_TOKEN);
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
    expect(wrapper.text()).not.toContain(NP_TOKEN);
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
    expect(wrapper.text()).not.toContain(API_TOKEN);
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

  it('reuses the shared form for the password', async () => {
    await open();
    await wrapper.get('[data-test="open-password"]').trigger('click');
    await flushPromises();
    const dialog = openDialog();
    expect(dialog.text()).toContain('Current password');
    expect(dialog.findAll('input[type="password"]')).toHaveLength(3);
  });
});