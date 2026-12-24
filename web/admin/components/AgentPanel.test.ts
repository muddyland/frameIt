import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Frame, FrameAgent } from '../api/types';
import { useConfirmStore } from '../stores/confirm';
import { useToastStore } from '../stores/toasts';
import { frame, json, resetClient, serve, type Call, type Handler } from '../testing';
import AgentPanel from './AgentPanel.vue';

const AGENT: FrameAgent = {
  connected: true,
  version: '2.0.0+old',
  arch: 'arm64',
  hostname: 'hallway',
  os: 'Debian GNU/Linux 13 (trixie)',
  last_seen: '2026-12-23T09:59:00Z',
  update_available: false,
};
const OUTDATED = frame({ agent: { ...AGENT, update_available: true } });
const UPDATED = frame({ agent: { ...AGENT, version: '2.0.0+new' } });

const INFO = {
  hostname: 'hallway',
  uptime_seconds: 90_061,
  cpu_percent: 12.5,
  ram_percent: 44.44,
  disk_percent: 66.6,
  cpu_temp: 48.3,
  version: '2.0.0+old',
  arch: 'arm64',
  os: 'Debian GNU/Linux 13 (trixie)',
};

const relay = (method: string) => `POST /frames/1/agent/${method}`;
const result = (value: unknown) => () => json({ result: value });
const offline = () => json({ detail: 'agent offline' }, 503);

function handlers(over: Record<string, Handler> = {}): Record<string, Handler> {
  return {
    [relay('system.info')]: result(INFO),
    [relay('system.services')]: result({ 'frameit-agent': true, 'frameit-ui': false }),
    [relay('display.status')]: result({ on: true }),
    [relay('network.status')]: result({
      hostname: 'hallway',
      interfaces: [{ name: 'wlan0', ip: '10.0.0.5' }],
      ssid: 'HomeNet',
    }),
    'GET /agents/releases/manifest': () => json({ version: '2.0.0+new', files: {} }),
    ...over,
  };
}

let wrapper: VueWrapper;

async function open(over: Record<string, Handler> = {}, f: Frame = frame({ agent: AGENT })) {
  const calls = serve(handlers(over));
  const pinia = createPinia();
  setActivePinia(pinia);
  wrapper = mount(AgentPanel, {
    props: { frame: f },
    attachTo: document.body,
    global: { plugins: [pinia] },
  });
  await flushPromises();
  return calls;
}

const get = (name: string) => wrapper.get(`[data-test="${name}"]`);
const has = (name: string) => wrapper.find(`[data-test="${name}"]`).exists();
const sent = (calls: Call[], method: string) =>
  calls.filter((c) => c.path === `/frames/1/agent/${method}`);
const toasts = () => useToastStore().items.map((t) => `${t.kind}: ${t.text}`);

async function click(name: string) {
  await get(name).trigger('click');
  await flushPromises();
}

/** A response body the test feeds by hand; it fails when the request is aborted, as fetch's does. */
function openStream() {
  let feed!: ReadableStreamDefaultController<Uint8Array>;
  let signal: AbortSignal | undefined;
  const body = new ReadableStream<Uint8Array>({ start: (c) => void (feed = c) });
  return {
    respond(init: RequestInit) {
      signal = init.signal ?? undefined;
      signal?.addEventListener('abort', () => feed.error(signal?.reason));
      return new Response(body, { headers: { 'Content-Type': 'text/plain' } });
    },
    async send(text: string) {
      feed.enqueue(new TextEncoder().encode(text));
      await flushPromises();
    },
    async end() {
      feed.close();
      await flushPromises();
    },
    aborted: () => signal?.aborted,
  };
}

/** `serve` with one path that streams. */
function streamOn(method: string, stream: ReturnType<typeof openStream>) {
  const rest = globalThis.fetch;
  vi.stubGlobal('fetch', (url: string, init: RequestInit = {}) =>
    url === `/api/frames/1/agent/${method}`
      ? Promise.resolve(stream.respond(init))
      : rest(url, init),
  );
}

const text = (body: string) => () =>
  new Response(body, { headers: { 'Content-Type': 'text/plain' } });

beforeEach(() => {
  resetClient();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
});

afterEach(() => {
  wrapper?.unmount();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('status', () => {
  it('shows the system, the services, the display and the network', async () => {
    await open();
    const system = get('system').text();
    for (const s of ['12.5%', '44.4%', '66.6%', '48.3 °C', '1d 1h', '2.0.0+old', 'arm64', 'trixie']) {
      expect(system).toContain(s);
    }
    expect(get('frameit-agent').text()).toContain('running');
    expect(get('frameit-ui').text()).toContain('stopped');
    expect(get('display').get<HTMLInputElement>('input').element.checked).toBe(true);
    expect(get('network').text()).toContain('HomeNet');
    expect(get('network').text()).toContain('10.0.0.5');
    expect(has('update')).toBe(false);
  });

  it('says once that the agent is offline, and picks up when it is back', async () => {
    let up = false;
    const flaky = (value: unknown): Handler => () => (up ? json({ result: value }) : offline());
    const calls = await open({
      [relay('system.info')]: flaky(INFO),
      [relay('system.services')]: flaky({ 'frameit-agent': true, 'frameit-ui': true }),
      [relay('display.status')]: flaky({ on: true }),
      [relay('network.status')]: flaky({ hostname: 'hallway', interfaces: [], ssid: 'HomeNet' }),
    });
    expect(get('offline').text()).toContain('Agent offline');
    expect(wrapper.findAll('.alert')).toHaveLength(1);

    up = true;
    await vi.advanceTimersByTimeAsync(5_000);
    await flushPromises();
    expect(has('offline')).toBe(false);
    expect(get('system').text()).toContain('12.5%');
    expect(get('network').text()).toContain('HomeNet');
    expect(sent(calls, 'network.status')).toHaveLength(2);
  });

  it("shows the agent's own message for a 502, which is not offline", async () => {
    await open({
      [relay('system.info')]: () => json({ detail: 'cannot read /proc', code: 'failed' }, 502),
    });
    expect(get('info-error').text()).toBe('cannot read /proc');
    expect(has('offline')).toBe(false);
  });

  it('starts no second round while one is still out, and stops when closed', async () => {
    let answer!: (r: Response) => void;
    const calls = await open({
      [relay('system.info')]: () => new Promise((r) => (answer = r)),
    });
    await vi.advanceTimersByTimeAsync(30_000);
    expect(sent(calls, 'system.info')).toHaveLength(1);

    answer(json({ result: INFO }));
    await flushPromises();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(sent(calls, 'system.info')).toHaveLength(2);

    await wrapper.setProps({ frame: null });
    answer(json({ result: INFO }));
    await vi.advanceTimersByTimeAsync(30_000);
    expect(sent(calls, 'system.info')).toHaveLength(2);
  });
});

describe('actions', () => {
  it('switches the display, and puts the switch back if that fails', async () => {
    let fails = false;
    const calls = await open({
      [relay('display.set')]: (c) =>
        fails ? json({ detail: 'xset failed', code: 'failed' }, 502) : json({ result: c.body }),
    });
    const toggle = get('display').get<HTMLInputElement>('input');
    await toggle.setValue(false);
    await flushPromises();
    expect(sent(calls, 'display.set')[0].body).toEqual({ on: false });
    expect(toggle.element.checked).toBe(false);

    fails = true;
    await toggle.setValue(true);
    await flushPromises();
    expect(toggle.element.checked).toBe(false);
    expect(toasts()).toEqual(['error: Hallway: xset failed']);
  });

  it('drops a display answer from before the switch', async () => {
    let answer!: (r: Response) => void;
    const statuses: Handler[] = [result({ on: true }), () => new Promise((r) => (answer = r))];
    const calls = await open({
      [relay('display.status')]: (c) => statuses.shift()!(c),
      [relay('display.set')]: (c) => json({ result: c.body }),
    });
    await vi.advanceTimersByTimeAsync(5_000);
    expect(sent(calls, 'display.status')).toHaveLength(2);

    const toggle = get('display').get<HTMLInputElement>('input');
    await toggle.setValue(false);
    await flushPromises();
    // Enabled again: the switch is over, and only the old poll is still out.
    expect(toggle.element.disabled).toBe(false);
    answer(json({ result: { on: true } }));
    await flushPromises();
    expect(toggle.element.checked).toBe(false);
  });

  it('does not poll the display while it is being switched', async () => {
    const calls = await open({ [relay('display.set')]: () => new Promise(() => {}) });
    await get('display').get('input').setValue(false);
    await vi.advanceTimersByTimeAsync(5_000);
    // The round went out, without the display.
    expect(sent(calls, 'system.info')).toHaveLength(2);
    expect(sent(calls, 'display.status')).toHaveLength(1);
  });

  it('restarts a service and reports one that did not', async () => {
    let ok = true;
    const calls = await open({
      [relay('system.service_restart')]: () => json({ result: { ok, output: 'unit is masked\n' } }),
    });
    await wrapper.get('[aria-label="Restart frameit-ui"]').trigger('click');
    await flushPromises();
    expect(sent(calls, 'system.service_restart')[0].body).toEqual({ name: 'frameit-ui' });
    ok = false;
    await wrapper.get('[aria-label="Restart frameit-ui"]').trigger('click');
    await flushPromises();
    expect(toasts()).toEqual([
      'success: Hallway: frameit-ui restarted',
      'error: Hallway: unit is masked',
    ]);
  });

  it('does not call a kiosk reload that failed a success', async () => {
    await open({ [relay('kiosk.reload')]: result({ ok: false }) });
    await click('kiosk-reload');
    expect(toasts()).toHaveLength(1);
    expect(toasts()[0]).toMatch(/^error: Hallway: the kiosk didn't restart/);
  });

  it('reboots only after a yes', async () => {
    const calls = await open({ [relay('system.reboot')]: result({ message: 'Rebooting' }) });
    await click('reboot');
    useConfirmStore().answer(false);
    await flushPromises();
    expect(sent(calls, 'system.reboot')).toHaveLength(0);

    await click('reboot');
    useConfirmStore().answer(true);
    await flushPromises();
    expect(sent(calls, 'system.reboot')).toHaveLength(1);
    expect(toasts()).toEqual(['success: Hallway: rebooting']);
  });

  it('does not reboot when the panel closed under the question', async () => {
    const calls = await open({ [relay('system.reboot')]: result({ message: 'Rebooting' }) });
    await click('reboot');
    await wrapper.setProps({ frame: null });
    useConfirmStore().answer(true);
    await flushPromises();
    expect(sent(calls, 'system.reboot')).toHaveLength(0);
  });
});

describe('apt', () => {
  it('shows the lines as they arrive, then the exit code', async () => {
    await open();
    const stream = openStream();
    streamOn('apt.update', stream);
    await click('apt-update');
    await stream.send('Hit:1 http://deb.debian.org trixie\n');
    expect(get('apt').get('pre').text()).toBe('Hit:1 http://deb.debian.org trixie');
    expect(get('apt-upgrade').attributes('disabled')).toBeDefined();
    expect(has('apt-result')).toBe(false);

    await stream.send('[frameit] exit code 0\n');
    await stream.end();
    expect(get('apt-result').text()).toBe('Finished with exit code 0.');
    expect(get('apt-result').classes()).not.toContain('failed');
    expect(get('apt-upgrade').attributes('disabled')).toBeUndefined();
  });

  it.each([
    ['a non-zero exit code', 'E: oops\n[frameit] exit code 100\n', 'Finished with exit code 100.'],
    ['a lost agent', 'Hit:1\n[frameit] error: agent offline\n', 'agent offline'],
    ['no last word', '[frameit] exit code 0\nHit:1\n', 'The output ended without an exit code.'],
  ])('marks %s as failed', async (_, body, message) => {
    await open({ [relay('apt.upgrade')]: text(body) });
    await click('apt-upgrade');
    expect(get('apt-result').text()).toBe(message);
    expect(get('apt-result').classes()).toContain('failed');
  });

  it('words busy, and keeps the reason the agent gave', async () => {
    await open({
      [relay('apt.update')]: () =>
        json({ detail: 'apt is already running, or restarting', code: 'busy' }, 502),
    });
    await click('apt-update');
    expect(get('apt-result').text()).toBe(
      'Another apt run is in progress. The agent says: apt is already running, or restarting',
    );
  });

  it('says so when the agent is offline', async () => {
    await open({ [relay('apt.update')]: offline });
    await click('apt-update');
    expect(get('apt-result').text()).toBe('agent offline');
  });

  it('aborts the request when the panel closes, and starts clean the next time', async () => {
    await open();
    const stream = openStream();
    streamOn('apt.upgrade', stream);
    await click('apt-upgrade');
    await stream.send('Reading package lists...\n');
    expect(stream.aborted()).toBe(false);

    await wrapper.setProps({ frame: null });
    await flushPromises();
    expect(stream.aborted()).toBe(true);
    expect(toasts()).toEqual([]);

    await wrapper.setProps({ frame: frame({ agent: AGENT }) });
    await flushPromises();
    expect(get('apt').text()).not.toContain('Reading package lists');
    expect(get('apt-upgrade').attributes('disabled')).toBeUndefined();
  });

  it('keeps running while the frame list is polled', async () => {
    await open();
    const stream = openStream();
    streamOn('apt.upgrade', stream);
    await click('apt-upgrade');
    await wrapper.setProps({ frame: frame({ agent: { ...AGENT, connected: false } }) });
    await stream.send('Unpacking\n');
    expect(stream.aborted()).toBe(false);
    expect(get('apt').get('pre').text()).toBe('Unpacking');
  });
});

describe('WiFi', () => {
  const PSK = 'not-shown-anywhere';

  async function fill(ssid: string) {
    await get('ssid').setValue(ssid);
    await get('psk').setValue(PSK);
    await get('wifi').get('form').trigger('submit');
  }

  it('scans, takes a network from the list and connects', async () => {
    const calls = await open({
      [relay('wifi.scan')]: result({ networks: [{ ssid: 'Cafe', signal: 40 }] }),
      [relay('wifi.connect')]: result({ ok: true, output: '' }),
    });
    await click('wifi-scan');
    await click('found');
    expect(get('ssid').element).toHaveProperty('value', 'Cafe');
    await get('psk').setValue(PSK);
    await get('wifi').get('form').trigger('submit');
    await flushPromises();
    expect(sent(calls, 'wifi.connect')[0].body).toEqual({ ssid: 'Cafe', psk: PSK });
    expect(toasts()).toEqual(['success: Hallway: connected to Cafe']);
  });

  it('drops the password before the answer, and never shows it', async () => {
    let answer!: (r: Response) => void;
    await open({ [relay('wifi.connect')]: () => new Promise((r) => (answer = r)) });
    await fill('Cafe');
    expect(get('psk').element).toHaveProperty('value', '');

    answer(json({ detail: 'secrets were required', code: 'failed' }, 502));
    await flushPromises();
    expect(toasts()).toEqual(['error: Hallway: secrets were required']);
    expect(get('psk').element).toHaveProperty('value', '');
    expect(document.body.innerHTML).not.toContain(PSK);
  });

  it.each([
    [503, 'agent offline'],
    [504, 'the agent did not answer in time'],
  ])('explains a %i while switching networks', async (status, detail) => {
    await open({ [relay('wifi.connect')]: () => json({ detail }, status) });
    await fill('Cafe');
    await flushPromises();
    expect(toasts()[0]).toContain('no answer while switching to Cafe');
  });
});

describe('agent update', () => {
  const accepted = { [relay('agent.update')]: result({ message: 'updated; restarting' }) };

  it('offers it, waits for the new version, and says which one it is', async () => {
    const answers = [
      () => json(OUTDATED),
      () => json(frame({ agent: { ...AGENT, connected: false, update_available: true } })),
      () => json({ detail: 'oops' }, 500),
      () => json(UPDATED),
    ];
    const calls = await open(
      { ...accepted, 'GET /frames/1': () => (answers.shift() ?? (() => json(UPDATED)))() },
      OUTDATED,
    );
    expect(get('update-text').text()).toBe('Update available: 2.0.0+old → 2.0.0+new');

    await click('update-agent');
    expect(sent(calls, 'agent.update')).toHaveLength(1);
    for (let i = 0; i < 3; i++) {
      expect(get('update-text').text()).toContain('Waiting for the agent');
      expect(get('update-agent').attributes('disabled')).toBeDefined();
      await vi.advanceTimersByTimeAsync(3_000);
      await flushPromises();
    }
    // The list this panel's frame comes from still has the old version here.
    expect(get('update-text').text()).toBe('Updated to 2.0.0+new.');
    await wrapper.setProps({ frame: UPDATED });
    expect(get('update-text').text()).toBe('Updated to 2.0.0+new.');
    expect(has('update-agent')).toBe(false);
  });

  it('shows the new version at once, not "offline" until the next poll', async () => {
    let updated = false;
    await open(
      {
        ...accepted,
        [relay('system.info')]: () =>
          updated ? json({ result: { ...INFO, version: '2.0.0+new' } }) : json({ result: INFO }),
        'GET /frames/1': () => json(updated ? UPDATED : OUTDATED),
        [relay('wifi.scan')]: offline,
      },
      OUTDATED,
    );
    await click('update-agent');
    await click('wifi-scan');
    expect(has('offline')).toBe(true);
    updated = true;
    await vi.advanceTimersByTimeAsync(3_000);
    await flushPromises();
    expect(get('update-text').text()).toBe('Updated to 2.0.0+new.');
    expect(has('offline')).toBe(false);
    expect(get('system').text()).toContain('2.0.0+new');
  });

  it('gives up after 60 s, but still notices a late one', async () => {
    const calls = await open({ ...accepted, 'GET /frames/1': () => json(OUTDATED) }, OUTDATED);
    await click('update-agent');
    await vi.advanceTimersByTimeAsync(57_000);
    await flushPromises();
    expect(get('update-text').text()).toContain('Waiting for the agent');
    await vi.advanceTimersByTimeAsync(3_000);
    await flushPromises();
    expect(get('update-text').text()).toContain("hasn't come back with the new version");
    expect(get('update-agent').text()).toBe('Try again');

    const checks = calls.filter((c) => c.path === '/frames/1').length;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(calls.filter((c) => c.path === '/frames/1')).toHaveLength(checks);
    await wrapper.setProps({ frame: UPDATED });
    expect(get('update-text').text()).toBe('Updated to 2.0.0+new.');
  });

  it('waits after a 504 too: the download goes on', async () => {
    await open(
      {
        [relay('agent.update')]: () => json({ detail: 'no answer in time' }, 504),
        'GET /frames/1': () => json(OUTDATED),
      },
      OUTDATED,
    );
    await click('update-agent');
    expect(get('update-text').text()).toContain('Waiting for the agent');
    expect(toasts()).toEqual([]);
  });

  it('can be tried again after a refusal', async () => {
    await open(
      {
        [relay('agent.update')]: () =>
          json({ detail: 'apt is already running', code: 'busy' }, 502),
      },
      OUTDATED,
    );
    await click('update-agent');
    expect(toasts()).toEqual(['error: Hallway: apt is already running']);
    expect(get('update-text').text()).toContain('Update available');
    expect(get('update-agent').attributes('disabled')).toBeUndefined();
  });

  it('stops checking when the panel closes', async () => {
    const calls = await open({ ...accepted, 'GET /frames/1': () => json(OUTDATED) }, OUTDATED);
    await click('update-agent');
    await wrapper.setProps({ frame: null });
    const checks = calls.filter((c) => c.path === '/frames/1').length;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls.filter((c) => c.path === '/frames/1')).toHaveLength(checks);
  });
});
