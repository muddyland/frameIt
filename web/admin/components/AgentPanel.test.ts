import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Frame, FrameAgent } from '../api/types';
import { frame, json, resetClient, serve, type Handler } from '../testing';
import { useConfirmStore } from '../stores/confirm';
import AgentPanel from './AgentPanel.vue';

const AGENT: FrameAgent = {
  connected: true,
  version: '1.0.0',
  arch: 'arm64',
  hostname: 'hallway',
  os: 'Debian GNU/Linux 13 (trixie)',
  last_seen: '2026-12-23T09:59:00Z',
  update_available: false,
};

const INFO = {
  hostname: 'hallway',
  uptime_seconds: 90_061, // 1d 1h
  cpu_percent: 12.5,
  ram_percent: 44.44,
  disk_percent: 66.6,
  cpu_temp: 48.3,
  version: '1.0.0',
  arch: 'arm64',
  os: 'Debian GNU/Linux 13 (trixie)',
};

const SERVICES = { 'frameit-agent': true, 'frameit-ui': false };

const NET = {
  hostname: 'hallway',
  interfaces: [{ name: 'wlan0', ip: '10.0.0.5' }],
  ssid: 'HomeNet',
};

/** The relay answers the panel's loads; tests override what they care about. */
function relay(over: Record<string, Handler> = {}): Record<string, Handler> {
  return {
    'POST /frames/1/agent/system.info': () => json({ result: INFO }),
    'POST /frames/1/agent/system.services': () => json({ result: SERVICES }),
    'POST /frames/1/agent/network.status': () => json({ result: NET }),
    'POST /frames/1/agent/display.status': () => json({ result: { on: true } }),
    'GET /agents/releases/manifest': () => json({ version: '2.0.0', files: {} }),
    ...over,
  };
}

let wrapper: VueWrapper | null = null;

function mountPanel(frameOver: Partial<Frame> = {}) {
  const pinia = createPinia();
  setActivePinia(pinia);
  wrapper = mount(AgentPanel, {
    props: { open: true, frame: frame({ agent: AGENT, ...frameOver }) },
    attachTo: document.body,
    global: { plugins: [pinia] },
  });
  return wrapper;
}

beforeEach(() => {
  resetClient();
});

afterEach(() => {
  wrapper?.unmount();
  wrapper = null;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('agent panel', () => {
  it('loads the system stats, services, network and display', async () => {
    serve(relay());
    const w = mountPanel();
    await flushPromises();

    expect(w.get('[data-test="hostname"]').text()).toBe('hallway');
    expect(w.get('[data-test="version"]').text()).toBe('1.0.0');
    expect(w.get('[data-test="uptime"]').text()).toBe('1d 1h');
    expect(w.get('[data-test="cpu"]').text()).toBe('12.5%');
    expect(w.get('[data-test="ram"]').text()).toBe('44.4%');
    expect(w.get('[data-test="disk"]').text()).toBe('66.6%');
    expect(w.get('[data-test="temp"]').text()).toBe('48.3 °C');

    const rows = w.findAll('.service-list li');
    expect(rows).toHaveLength(2);
    expect(rows[0].find('.dot.ok')).toHaveLength(1);
    expect(rows[1].find('.dot.danger')).toHaveLength(1);

    const toggle = w.get('input[type="checkbox"]');
    expect((toggle.element as HTMLInputElement).checked).toBe(true);

    expect(w.get('[data-test="network"]').text()).toContain('Connected to HomeNet');
    expect(w.text()).toContain('wlan0: 10.0.0.5');
  });

  it('says agent offline when the relay cannot reach it', async () => {
    const offline = () => json({ detail: 'agent offline' }, 503);
    serve(
      relay({
        'POST /frames/1/agent/system.info': offline,
        'POST /frames/1/agent/system.services': offline,
        'POST /frames/1/agent/network.status': offline,
        'POST /frames/1/agent/display.status': offline,
      }),
    );
    const w = mountPanel();
    await flushPromises();
    expect(w.get('[data-test="offline"]').text()).toContain('Agent offline');
  });

  it('words a busy refusal the way the issue asks', async () => {
    serve(
      relay({
        'POST /frames/1/agent/apt.update': () =>
          json({ detail: 'another apt command is running', code: 'busy' }, 502),
      }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('[data-test="apt-update"]').trigger('click');
    await flushPromises();
    expect(w.get('[data-test="apt-status"]').text()).toBe('another apt run is in progress');
  });

  it('streams apt output and shows the exit code', async () => {
    serve(
      relay({
        'POST /frames/1/agent/apt.update': () =>
          new Response('Hit:1 http://deb.in debian\nReading package lists...\n[frameit] exit code 0\n', {
            status: 200,
            headers: { 'Content-Type': 'text/plain' },
          }),
      }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('[data-test="apt-update"]').trigger('click');
    await flushPromises();
    expect(w.text()).toContain('Hit:1 http://deb.in debian');
    expect(w.get('[data-test="apt-status"]').text()).toBe('Finished with exit code 0');
    expect(w.get('[data-test="apt-status"]').classes()).not.toContain('failed');
  });

  it('marks a failed run from the error line of the stream', async () => {
    serve(
      relay({
        'POST /frames/1/agent/apt.upgrade': () =>
          new Response('Reading...\n[frameit] error: E: Unable to locate package\n', {
            status: 200,
            headers: { 'Content-Type': 'text/plain' },
          }),
      }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('[data-test="apt-upgrade"]').trigger('click');
    await flushPromises();
    const status = w.get('[data-test="apt-status"]');
    expect(status.text()).toBe('E: Unable to locate package');
    expect(status.classes()).toContain('failed');
  });

  it('aborts the stream when the panel closes, so the server cancels the run', async () => {
    let captured: AbortSignal | null = null;
    vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
      if (url === '/api/frames/1/agent/apt.update') {
        captured = init.signal ?? null;
        let controller: ReadableStreamDefaultController<Uint8Array> | null = null;
        const stream = new ReadableStream<Uint8Array>({
          start(c) {
            controller = c;
            c.enqueue(new TextEncoder().encode('Hit:1 http://deb.in debian\n'));
          },
          // The run is still going: no more data arrives on its own.
          pull() {
            return new Promise(() => {});
          },
        });
        init.signal?.addEventListener('abort', () => {
          // A real fetch errors the pending read when the client goes away.
          try {
            controller?.error(new DOMException('The operation was aborted.', 'AbortError'));
          } catch {
            // Already closed; nothing to error.
          }
        });
        return new Response(stream, { status: 200, headers: { 'Content-Type': 'text/plain' } });
      }
      return json({ detail: 'not found' }, 404);
    });

    const w = mountPanel();
    await flushPromises();
    await w.get('[data-test="apt-update"]').trigger('click');
    await flushPromises();
    expect(w.text()).toContain('Hit:1 http://deb.in debian');
    expect(captured?.aborted).toBe(false);

    await w.setProps({ open: false });
    await flushPromises();
    // Closing the panel aborts the fetch; that is what makes the server send
    // `cancel` to the agent.
    expect(captured?.aborted).toBe(true);
  });

  it('waits for the agent to reconnect with the new version after an update', async () => {
    vi.useFakeTimers();
    let polls = 0;
    serve(
      relay({
        'POST /frames/1/agent/agent.update': () => json({ result: { message: 'updating' } }),
        'GET /frames/1': () => {
          polls += 1;
          return json(
            frame({
              agent: { ...AGENT, version: polls >= 2 ? '2.0.0' : '1.0.0' },
            }),
          );
        },
      }),
    );
    const w = mountPanel({ agent: { ...AGENT, update_available: true } });
    await flushPromises();

    expect(w.get('[data-test="update-line"]').text()).toContain('1.0.0 → 2.0.0');
    await w.get('[data-test="agent-update"]').trigger('click');
    await flushPromises();

    // The reconnect wait checks every three seconds. The first check still
    // sees the old version; the second sees the agent back on the new one.
    await vi.advanceTimersByTimeAsync(3_000);
    await flushPromises();
    expect(w.find('[data-test="update-message"]').exists()).toBe(false);
    await vi.advanceTimersByTimeAsync(3_000);
    await flushPromises();
    expect(w.get('[data-test="update-message"]').text()).toContain('Updated to 2.0.0.');
  });

  it('says so after a minute instead of waiting for the agent forever', async () => {
    vi.useFakeTimers();
    serve(
      relay({
        'POST /frames/1/agent/agent.update': () => json({ result: { message: 'updating' } }),
        // The agent never comes back with the new version.
        'GET /frames/1': () => json(frame({ agent: { ...AGENT, update_available: true } })),
      }),
    );
    const w = mountPanel({ agent: { ...AGENT, update_available: true } });
    await flushPromises();
    await w.get('[data-test="agent-update"]').trigger('click');
    await flushPromises();

    for (let i = 0; i < 25; i += 1) {
      await vi.advanceTimersByTimeAsync(3_000);
      await flushPromises();
      if (w.find('[data-test="update-message"]').exists()) break;
    }
    expect(w.get('[data-test="update-message"]').text()).toContain('has not come back');
  });

  it('scans, picks a network and connects without keeping the password', async () => {
    const calls = serve(
      relay({
        'POST /frames/1/agent/wifi.scan': () =>
          json({
            result: {
              networks: [
                { ssid: 'HomeNet', signal: 80 },
                { ssid: 'Cafe', signal: 40 },
              ],
            },
          }),
        'POST /frames/1/agent/wifi.connect': (call) => {
          expect(call.body).toEqual({ ssid: 'Cafe', psk: 'geheim' });
          return json({ result: { ok: true, output: 'Connected' } });
        },
      }),
    );
    const w = mountPanel();
    await flushPromises();

    await w.get('[data-test="wifi-scan"]').trigger('click');
    await flushPromises();
    const networks = w.findAll('[data-test="network"]');
    expect(networks).toHaveLength(2);

    await networks[1].trigger('click');
    const psk = w.get('[data-test="psk"]');
    await psk.setValue('geheim');
    await w.get('[data-test="wifi-connect"]').trigger('click');
    await flushPromises();

    expect(
      calls.some((c) => c.method === 'POST' && c.path === '/frames/1/agent/wifi.connect'),
    ).toBe(true);
    // The password is gone from the field, and the connect form with it.
    expect(w.find('[data-test="psk"]').exists()).toBe(false);
  });

  it('restarts a service and reloads its status', async () => {
    const calls = serve(
      relay({
        'POST /frames/1/agent/system.service_restart': (call) => {
          expect(call.body).toEqual({ name: 'frameit-ui' });
          return json({ result: { ok: true, output: 'restarted' } });
        },
      }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('[aria-label="Restart frameit-ui"]').trigger('click');
    await flushPromises();
    expect(
      calls.some((c) => c.path === '/frames/1/agent/system.service_restart'),
    ).toBe(true);
    // The status reload went out as its own call.
    expect(
      calls.filter((c) => c.path === '/frames/1/agent/system.services').length,
    ).toBeGreaterThanOrEqual(2);
  });

  it('reboots only after the confirmation is agreed to', async () => {
    const calls = serve(
      relay({ 'POST /frames/1/agent/system.reboot': () => json({ result: { message: 'rebooting' } }) }),
    );
    mountPanel();
    await flushPromises();

    await wrapper?.get('[data-test="reboot"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.path === '/frames/1/agent/system.reboot')).toBe(false);

    useConfirmStore().answer(false);
    await flushPromises();
    expect(calls.some((c) => c.path === '/frames/1/agent/system.reboot')).toBe(false);

    await wrapper?.get('[data-test="reboot"]').trigger('click');
    await flushPromises();
    useConfirmStore().answer(true);
    await flushPromises();
    expect(calls.some((c) => c.path === '/frames/1/agent/system.reboot')).toBe(true);
  });

  it('turns the display off and on again', async () => {
    const calls = serve(
      relay({
        'POST /frames/1/agent/display.set': (call) => {
          expect(call.body).toEqual({ on: false });
          return json({ result: { on: false } });
        },
      }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('input[type="checkbox"]').setValue(false);
    await flushPromises();
    expect(calls.some((c) => c.path === '/frames/1/agent/display.set')).toBe(true);
  });

  it('reloads the kiosk', async () => {
    const calls = serve(
      relay({ 'POST /frames/1/agent/kiosk.reload': () => json({ result: { ok: true } }) }),
    );
    const w = mountPanel();
    await flushPromises();
    await w.get('[data-test="kiosk-reload"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.path === '/frames/1/agent/kiosk.reload')).toBe(true);
  });
});