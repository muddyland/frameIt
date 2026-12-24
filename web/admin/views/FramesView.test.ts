import { flushPromises, type DOMWrapper, type VueWrapper } from '@vue/test-utils';
import type { Router } from 'vue-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { EnrollmentToken, Frame, FrameAgent } from '../api/types';
import { frame, json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';
import { useConfirmStore } from '../stores/confirm';
import { useToastStore } from '../stores/toasts';

const SUMMARY = {
  posters_active: 0,
  posters_total: 0,
  trailers_active: 0,
  trailers_total: 0,
  trailers_ready: 0,
  trailers_error: 0,
  tokens_unused: 0,
  activity: [],
};

const AGENT: FrameAgent = {
  connected: true,
  version: '1.0.0',
  arch: 'arm64',
  hostname: 'kitchen',
  os: 'Debian GNU/Linux 13 (trixie)',
  last_seen: '2026-12-23T09:59:00Z',
  update_available: false,
};

function page(over: Record<string, Handler> = {}, frames: Frame[] = [frame()]): Record<string, Handler> {
  return {
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /settings': () => json({ dashboard_refresh_seconds: 30 }),
    'GET /frames': () => json(frames),
    'GET /dashboard/summary': () => json(SUMMARY),
    'GET /enrollment-tokens': () => json([]),
    'GET /posters': () => json([]),
    'GET /trailers': () => json([]),
    ...over,
  };
}

let wrapper: VueWrapper;
let router: Router;

async function open(over: Record<string, Handler> = {}, frames?: Frame[]) {
  const calls = serve(page(over, frames));
  const app = await mountApp('/frames');
  wrapper = app.wrapper;
  router = app.router;
  return calls;
}

/** The dialogs that are open right now; the page carries several closed ones. */
function openDialogs(): DOMWrapper<HTMLDialogElement>[] {
  return wrapper.findAll('dialog').filter((d) => (d.element as HTMLDialogElement).open);
}

beforeEach(() => {
  resetClient();
});

afterEach(() => {
  wrapper?.unmount();
  vi.unstubAllGlobals();
});

describe('frames page', () => {
  it('lists the frames with the management actions', async () => {
    await open({}, [
      frame(),
      frame({ id: 2, name: 'Kitchen', agent: AGENT }),
    ]);
    const cards = wrapper.findAll('[data-test="frame-card"]');
    expect(cards).toHaveLength(2);

    // The card without an agent cannot open the panel; the connected one can.
    const noAgent = wrapper.get('[aria-label="No agent is enrolled for Hallway"]');
    expect((noAgent.element as HTMLButtonElement).disabled).toBe(true);
    const withAgent = wrapper.get('[aria-label="Agent on Kitchen"]');
    expect((withAgent.element as HTMLButtonElement).disabled).toBe(false);

    expect(wrapper.find('[aria-label="Configure Hallway"]').exists()).toBe(true);
    expect(wrapper.find('[aria-label="Delete Hallway"]').exists()).toBe(true);
    expect(wrapper.find('[aria-label="Refresh content on Hallway"]').exists()).toBe(true);
  });

  it('makes an enrollment token and shows the install command once', async () => {
    const expires = new Date(Date.now() + 86_400_000).toISOString();
    const calls = await open({
      'POST /enrollment-tokens': (call) => {
        expect(call.body).toEqual({});
        return json(
          {
            id: 9,
            created_at: new Date().toISOString(),
            expires_at: expires,
            used_at: null,
            frame_id: null,
            token: 'a'.repeat(64),
            install_command: `curl -sSL http://frameit/install.sh | bash -s -- --server http://frameit --token ${'a'.repeat(64)}`,
          },
          201,
        );
      },
    });
    await wrapper.get('[data-test="add-frame"]').trigger('click');
    await flushPromises();
    expect(openDialogs()).toHaveLength(1);

    await wrapper.get('[data-test="generate"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'POST' && c.path === '/enrollment-tokens'),
    ).toBe(true);

    expect(wrapper.get('[data-test="install-command"]').text()).toContain('install.sh');
    expect(wrapper.get('[data-test="token"]').text()).toBe('a'.repeat(64));
    expect(wrapper.get('[data-test="expiry"]').text()).toContain('Expires in');
  });

  it('re-enrols a frame from its card menu', async () => {
    const calls = await open({
      'POST /enrollment-tokens': (call) => {
        expect(call.body).toEqual({ frame_id: 1 });
        return json(
          {
            id: 9,
            created_at: new Date().toISOString(),
            expires_at: new Date(Date.now() + 86_400_000).toISOString(),
            used_at: null,
            frame_id: 1,
            token: 'b'.repeat(64),
            install_command: 'curl … | bash',
          },
          201,
        );
      },
    });
    await wrapper.get('[aria-label="More actions for Hallway"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="reenroll"]').trigger('click');
    await flushPromises();
    expect(openDialogs()[0].text()).toContain('Re-enrol Hallway');

    await wrapper.get('[data-test="generate"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'POST' && c.path === '/enrollment-tokens'),
    ).toBe(true);
  });

  it('lists the tokens and revokes an unused one', async () => {
    const pending: EnrollmentToken = {
      id: 7,
      created_at: '2026-12-23T10:00:00Z',
      expires_at: new Date(Date.now() + 3_600_000).toISOString(),
      used_at: null,
      frame_id: null,
    };
    const used: EnrollmentToken = {
      id: 6,
      created_at: '2026-12-20T10:00:00Z',
      expires_at: '2026-12-21T10:00:00Z',
      used_at: '2026-12-20T10:05:00Z',
      frame_id: 1,
    };
    const calls = await open({
      'GET /enrollment-tokens': () => json([pending, used]),
      'DELETE /enrollment-tokens/7': () => new Response(null, { status: 204 }),
    });

    expect(wrapper.get('[data-test="tokens"]').text()).toContain('Expires in');
    expect(wrapper.get('[data-test="tokens"]').text()).toContain('used · frame #1');

    await wrapper.get('[aria-label="Revoke token 7"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'DELETE' && c.path === '/enrollment-tokens/7'),
    ).toBe(true);
    expect(wrapper.find('[aria-label="Revoke token 7"]').exists()).toBe(false);
  });

  it('sends the agent update to every frame that offers one', async () => {
    const calls = await open(
      {
        'POST /frames/1/agent/agent.update': () => json({ result: { message: 'updating' } }),
        'POST /frames/2/agent/agent.update': () => json({ result: { message: 'updating' } }),
      },
      [
        frame({ agent: { ...AGENT, update_available: true } }),
        frame({ id: 2, name: 'Kitchen', agent: { ...AGENT, update_available: true } }),
        // Connected but up to date: not a target.
        frame({ id: 3, name: 'Loft', agent: AGENT }),
      ],
    );
    const button = wrapper.get('[data-test="update-all"]');
    expect(button.text()).toContain('Update all (2)');

    await button.trigger('click');
    await flushPromises();
    expect(calls.filter((c) => c.path.endsWith('/agent/agent.update'))).toHaveLength(2);
    expect(
      useToastStore().items.some((t) => t.text.includes('Update started on 2 frames')),
    ).toBe(true);
  });

  it('deletes a frame only after the confirmation is agreed to', async () => {
    const calls = await open(
      { 'DELETE /frames/1': () => new Response(null, { status: 204 }) },
      [frame(), frame({ id: 2, name: 'Kitchen', agent: AGENT })],
    );
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(2);

    await wrapper.get('[aria-label="Delete Hallway"]').trigger('click');
    await flushPromises();
    useConfirmStore().answer(false);
    await flushPromises();
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(2);
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);

    await wrapper.get('[aria-label="Delete Hallway"]').trigger('click');
    await flushPromises();
    useConfirmStore().answer(true);
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'DELETE' && c.path === '/frames/1'),
    ).toBe(true);
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(1);
  });

  it('saves the configure form and closes', async () => {
    const updated = frame({ interval_seconds: 600 });
    const calls = await open({
      'PATCH /frames/1': (call) => {
        expect(call.body).toEqual({
          name: 'Hallway',
          rotation: 0,
          interval_seconds: 600,
          content_mode: 'pool',
          pinned_type: null,
          pinned_id: null,
          show_now_playing: false,
        });
        return json(updated);
      },
    });

    await wrapper.get('[aria-label="Configure Hallway"]').trigger('click');
    await flushPromises();
    const dialog = openDialogs()[0];
    expect(dialog.text()).toContain('Configure — Hallway');

    await dialog.get('[data-test="interval"]').setValue('600');
    await dialog.get('[data-test="save"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.method === 'PATCH' && c.path === '/frames/1'),
    ).toBe(true);
    expect(openDialogs()).toHaveLength(0);
    expect(useToastStore().items.some((t) => t.text === 'Hallway: saved')).toBe(true);
  });
});