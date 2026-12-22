import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Frame, FrameAgent } from '../api/types';
import { frame, json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';

const NOW = Date.parse('2026-12-22T07:00:00Z');
const agent: FrameAgent = {
  connected: true,
  version: '2.0.0+abc1234',
  arch: 'arm',
  hostname: 'pi-hall',
  os: 'Debian GNU/Linux 13 (trixie)',
  last_seen: '2026-12-22T06:59:50Z',
  update_available: false,
};
const FRAMES: Frame[] = [
  frame({
    id: 1,
    last_seen: '2026-12-22T06:59:30Z',
    agent,
    preview: { type: 'poster', title: 'Dune', thumb_url: '/images/dune.jpg', shown_at: null },
  }),
  frame({
    id: 2,
    name: null,
    last_seen: '2026-12-22T04:00:00Z',
    agent: {
      ...agent,
      connected: false,
      hostname: 'pi-den',
      last_seen: '2026-12-22T05:00:00Z',
      update_available: true,
    },
    preview: { type: 'now_playing', title: null, thumb_url: null, shown_at: null },
  }),
  frame({ id: 3, name: '<b>Attic</b>' }),
];
const SUMMARY = {
  posters_active: 4,
  posters_total: 5,
  trailers_active: 1,
  trailers_total: 2,
  trailers_ready: 1,
  trailers_error: 0,
  tokens_unused: 1,
  activity: [
    {
      frame_name: 'Hallway',
      content_type: 'poster',
      shown_at: '2026-12-22T06:55:00Z',
      title: 'Dune',
      thumb_url: null,
    },
  ],
};

let wrapper: VueWrapper;

async function open(over: Record<string, Handler> = {}) {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /settings': () => json({ dashboard_refresh_seconds: 30 }),
    'GET /frames': () => json(FRAMES),
    'GET /dashboard/summary': () => json(SUMMARY),
    ...over,
  });
  wrapper = (await mountApp('/')).wrapper;
  return calls;
}

const texts = (selector: string) => wrapper.findAll(selector).map((e) => e.text());

beforeEach(() => {
  resetClient();
  vi.spyOn(Date, 'now').mockReturnValue(NOW);
});
afterEach(() => {
  wrapper.unmount();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('dashboard', () => {
  it('shows a card per frame with both states, the content and the last sighting', async () => {
    await open();
    expect(texts('[data-test="frame-card"] h2')).toEqual(['Hallway', 'pi-den', '<b>Attic</b>']);
    expect(texts('[data-test="frame-status"]')).toEqual(['Online', 'Offline', 'Never seen']);
    expect(texts('[data-test="agent-status"]')).toEqual([
      'Agent connected',
      'Agent disconnected, last seen 2h ago',
      'No agent',
    ]);
    expect(texts('[data-test="content"]')).toEqual([
      'PosterDune',
      'Now playingUntitled',
      'Nothing shown yet',
    ]);
    expect(texts('.facts li:first-child')).toEqual(['Seen 30s ago', 'Seen 3h ago', 'Seen never']);
  });

  it('adds up the frames and the content library', async () => {
    await open();
    const stats = Object.fromEntries(
      wrapper.findAll('.stats > div').map((d) => [d.get('dt').text(), d.get('dd').text()]),
    );
    expect(stats).toEqual({
      'Frames online': '1 / 3',
      'Agents connected': '1 / 2',
      'Agent updates': '1',
      '4 posters · 1 trailer': '5 in pool',
      'Trailers cached': '1 / 2',
      'Open enrollment tokens': '1',
    });
  });

  it('falls back to an icon when a thumbnail does not load', async () => {
    await open();
    const card = wrapper.get('[data-test="frame-card"]');
    await card.get('img').trigger('error');
    expect(card.find('img').exists()).toBe(false);
    expect(card.find('.preview svg').exists()).toBe(true);
  });

  it('tells a frame to show the next item', async () => {
    const calls = await open({ 'POST /frames/1/command': () => json({ ok: true }) });
    await wrapper.get('[aria-label="Next item on Hallway"]').trigger('click');
    await flushPromises();
    expect(calls.find((c) => c.method === 'POST')).toMatchObject({
      path: '/frames/1/command',
      body: { command: 'next' },
    });
    expect(texts('[data-test="toast"]')).toEqual(['Hallway: showing the next item']);
  });

  it('explains an empty installation', async () => {
    await open({ 'GET /frames': () => json([]) });
    expect(wrapper.text()).toContain('No frames yet');
  });

  it('keeps the cards and says so when a refresh fails', async () => {
    await open();
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('Failed to fetch')));
    await wrapper.get('main button').trigger('click');
    await flushPromises();
    expect(wrapper.get('[data-test="stale"]').text()).toContain("Can't reach the server");
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(3);
  });
});
