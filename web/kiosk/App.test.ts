import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Item, KioskEvent } from './api';
import App from './App.vue';

const TOKEN = '9f5670e7828a1601a813a05b1f1e0f68';
const POSTER: Item = { type: 'poster', url: '/images/a.png', title_above: 'Coming soon', title_below: 'In June' };
const TRAILER: Item = { type: 'trailer', youtube_id: 'aaaaaaaaaaa', title: 'Sintel', cached_url: '/videos/a.mp4' };
const MUSIC: Item = {
  type: 'now_playing',
  state: 'playing',
  url: '/images/now_playing/a.jpg?v=1',
  title: 'Song',
  artist: 'Band',
};

type YouTubeEvents = { onReady(): void; onStateChange(e: { data: number }): void; onError(): void };
let youTube: YouTubeEvents;
vi.mock('./youtube', async (original) => ({
  ...(await original<typeof import('./youtube')>()),
  youTubeFrame: () => document.createElement('div'),
  loadYouTube: async () => ({
    Player: function (_: HTMLElement, options: { events: YouTubeEvents }) {
      youTube = options.events;
      return { playVideo() {}, pauseVideo() {}, destroy() {}, getDuration: () => 100, getCurrentTime: () => 0 };
    },
  }),
}));

class FakeEventSource {
  static all: FakeEventSource[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  closed = false;
  constructor(readonly url: string) {
    FakeEventSource.all.push(this);
  }
  close() {
    this.closed = true;
  }
}

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

/** What the server answers. A function can also fail or never answer. */
let config: Record<string, unknown>;
let answerConfig: () => Response | Promise<Response>;
let item: Item;
let calls: { path: string; headers: Record<string, string> }[];
let app: VueWrapper;
const play = vi.fn<() => Promise<void>>();
const pause = vi.fn();

const reads = (what: 'config' | 'next') => calls.filter((c) => c.path.endsWith(`/${what}`)).length;
const seconds = (n: number) => vi.advanceTimersByTimeAsync(n * 1000);
const stream = () => FakeEventSource.all.at(-1)!;
const find = (name: string) => app.find(`[data-test="${name}"]`);

async function send(event: KioskEvent) {
  stream().onmessage!({ data: JSON.stringify(event) });
  await seconds(0);
}

/** Loads the page. `connected`: and its event stream opens. */
async function open({ address = `/kiosk/?frame=7#t=${TOKEN}`, connected = true } = {}) {
  window.history.replaceState(null, '', address);
  app = mount(App);
  await seconds(0);
  if (!connected) return;
  stream().onopen!();
  await seconds(0);
}

beforeEach(() => {
  vi.useFakeTimers();
  FakeEventSource.all = [];
  calls = [];
  config = { frame_id: 7, name: 'Hall', rotation: 0, interval_seconds: 300, display_on: true };
  answerConfig = () => json(config);
  item = POSTER;
  play.mockReset().mockResolvedValue();
  pause.mockReset();
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    calls.push({ path, headers: init.headers as Record<string, string> });
    if (path === '/api/kiosk/7/config') return answerConfig();
    return path === '/api/kiosk/7/next' ? json(item) : json({ detail: 'not found' }, 404);
  });
  vi.spyOn(HTMLMediaElement.prototype, 'play').mockImplementation(play);
  vi.spyOn(HTMLMediaElement.prototype, 'pause').mockImplementation(pause);
  vi.spyOn(HTMLMediaElement.prototype, 'load').mockImplementation(() => {});
});
afterEach(() => {
  app.unmount();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('the frame token', () => {
  it('leaves the address, and goes into the header everywhere but in the event stream', async () => {
    await open();
    expect(window.location.href).toMatch(/\/kiosk\/\?frame=7$/);
    expect(calls.length).toBeGreaterThan(1);
    for (const c of calls) {
      expect(c.path).not.toContain(TOKEN);
      expect(c.headers).toEqual({ 'X-Frame-Token': TOKEN });
    }
    expect(stream().url).toBe(`/api/kiosk/7/events?t=${TOKEN}`);
    expect(app.html()).not.toContain(TOKEN);
    expect(find('preview').exists()).toBe(false);
  });

  it('is absent in a preview, which says so and ignores the display of the real frame', async () => {
    config.display_on = false;
    await open({ address: '/kiosk/?frame=7' });
    expect(calls.every((c) => !('X-Frame-Token' in c.headers))).toBe(true);
    expect(stream().url).toBe('/api/kiosk/7/events');
    expect(find('preview').text()).toBe('Preview');
    await send({ type: 'display', on: false });
    expect(find('above').text()).toBe('Coming soon');
    await seconds(300);
    expect(reads('next')).toBe(2);
  });

  it('is absent in a preview: a trailer from YouTube is a picture, and none of its scripts run', async () => {
    item = { ...TRAILER, cached_url: null };
    await open({ address: '/kiosk/?frame=7' });
    expect(find('youtube').exists()).toBe(false);
    expect(find('trailer-still').attributes('src')).toBe('https://i.ytimg.com/vi/aaaaaaaaaaa/hqdefault.jpg');
    await seconds(14);
    expect(reads('next')).toBe(1);
    await seconds(1);
    expect(reads('next')).toBe(2);
  });

  it('is put back for a reload', async () => {
    await open();
    let address = '';
    vi.spyOn(window.location, 'reload').mockImplementation(() => {
      address = window.location.href;
    });
    await send({ type: 'command', command: 'refresh' });
    expect(address).toMatch(new RegExp(`/kiosk/\\?frame=7#t=${TOKEN}$`));
  });
});

describe('what is shown', () => {
  it('a poster with its banners', async () => {
    await open();
    expect(find('still').attributes('src')).toBe('/images/a.png');
    expect(find('above').text()).toBe('Coming soon');
    expect(find('below').text()).toBe('In June');
  });

  it('a poster that does not load is skipped', async () => {
    vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValueOnce(new Error('broken'));
    await open();
    expect(reads('next')).toBe(2);
    expect(find('still').exists()).toBe(true);
  });

  it('a cached trailer, and the next item when it ends', async () => {
    item = TRAILER;
    await open();
    const video = find('video');
    expect(video.attributes('src')).toBe('/videos/a.mp4');
    expect((video.element as HTMLVideoElement).muted).toBe(true);
    expect(play).toHaveBeenCalledOnce();
    expect(find('above').text()).toBe('Sintel');
    item = POSTER;
    await video.trigger('ended');
    await seconds(0);
    expect(reads('next')).toBe(2);
    expect(find('video').exists()).toBe(false);
    expect(find('still').exists()).toBe(true);
  });

  it('the next item once, when a video both reports an error and refuses to play', async () => {
    item = TRAILER;
    play.mockRejectedValueOnce(new DOMException('no', 'NotSupportedError'));
    await open();
    await find('video').trigger('error');
    await seconds(0);
    expect(reads('next')).toBe(2);
  });

  it('the same trailer again, from the start, when it is the only item', async () => {
    item = TRAILER;
    await open();
    const first = find('video').element;
    await find('video').trigger('ended');
    await seconds(0);
    expect(find('video').element).not.toBe(first);
    expect(play).toHaveBeenCalledTimes(2);
  });

  it('now playing: cover, title and artist, and a sign when it is paused', async () => {
    item = MUSIC;
    await open();
    expect(find('still').attributes('src')).toBe('/images/now_playing/a.jpg?v=1');
    expect(find('above').text()).toBe('Song');
    expect(find('below').text()).toBe('Band');
    expect(find('music-paused').exists()).toBe(false);
    item = { ...MUSIC, state: 'paused' };
    await send({ type: 'now_playing' });
    expect(find('music-paused').exists()).toBe(true);
    expect(find('still').exists()).toBe(true);
  });

  it('now playing without a cover: a placeholder, not the last cover', async () => {
    item = MUSIC;
    await open();
    item = { ...MUSIC, url: null, title: 'Other' };
    await send({ type: 'now_playing' });
    expect(find('still').exists()).toBe(false);
    expect(find('no-cover').exists()).toBe(true);
    // A cover that doesn't load is no reason to ask for another item.
    vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValueOnce(new Error('broken'));
    item = { ...MUSIC, url: '/images/now_playing/b.jpg?v=2' };
    await send({ type: 'now_playing' });
    expect(find('no-cover').exists()).toBe(true);
    expect(reads('next')).toBe(3);
  });

  it('now playing: a cover that failed once, as soon as it loads', async () => {
    vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValueOnce(new Error('502'));
    item = MUSIC;
    await open();
    expect(find('no-cover').exists()).toBe(true);
    await seconds(15);
    expect(find('still').attributes('src')).toBe(MUSIC.url);
    expect(find('no-cover').exists()).toBe(false);
  });

  it('now playing: the placeholder until the next cover is there, not the one before', async () => {
    item = MUSIC;
    await open();
    const decode = vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValueOnce(new Error('broken'));
    item = { ...MUSIC, url: '/images/now_playing/b.jpg?v=2' };
    await send({ type: 'now_playing' });
    let loaded = () => {};
    decode.mockImplementationOnce(() => new Promise((resolve) => (loaded = resolve)));
    item = { ...MUSIC, url: '/images/now_playing/c.jpg?v=3' };
    await send({ type: 'now_playing' });
    expect(find('no-cover').exists()).toBe(true);
    loaded();
    await seconds(0);
    expect(find('still').attributes('src')).toBe('/images/now_playing/c.jpg?v=3');
    expect(find('no-cover').exists()).toBe(false);
  });

  it('the newest picture, when an older one finishes loading after it', async () => {
    await open();
    let loaded = () => {};
    vi.spyOn(HTMLImageElement.prototype, 'decode').mockImplementationOnce(
      () => new Promise((resolve) => (loaded = resolve)),
    );
    item = { ...POSTER, url: '/images/b.png' };
    await send({ type: 'command', command: 'next' });
    item = POSTER;
    await send({ type: 'command', command: 'next' });
    loaded();
    await seconds(0);
    expect(find('still').attributes('src')).toBe('/images/a.png');
  });

  it('a poster that replaced one still loading is not skipped for it', async () => {
    let replaced = () => {};
    vi.spyOn(HTMLImageElement.prototype, 'decode').mockImplementationOnce(
      () => new Promise((_resolve, reject) => (replaced = () => reject(new Error('src changed')))),
    );
    await open();
    item = { ...POSTER, url: '/images/b.png' };
    await send({ type: 'command', command: 'next' });
    // What a browser does to decode() when the image gets another src.
    replaced();
    await seconds(0);
    expect(reads('next')).toBe(2);
    expect(find('still').attributes('src')).toBe('/images/b.png');
  });

  it('a cached trailer that is longer than the 60 s for loading, until 20 s past its end', async () => {
    item = TRAILER;
    await open();
    Object.defineProperty(find('video').element, 'duration', { value: 100, configurable: true });
    await find('video').trigger('loadedmetadata');
    await seconds(119);
    expect(reads('next')).toBe(1);
    await seconds(1);
    expect(reads('next')).toBe(2);
  });

  it('a trailer from YouTube: as long as it says, and the next item when it ends', async () => {
    item = { ...TRAILER, cached_url: null };
    await open();
    youTube.onReady();
    youTube.onStateChange({ data: 1 });
    await seconds(119);
    expect(reads('next')).toBe(1);
    youTube.onStateChange({ data: 0 });
    await seconds(0);
    expect(reads('next')).toBe(2);
  });

  it.each<[string, Item]>([
    ['poster', { ...POSTER, url: '/images/ok.png' }],
    ['cached trailer', TRAILER],
    ['YouTube trailer', { ...TRAILER, cached_url: null }],
  ])('a broken item is skipped at once again after a %s that worked', async (kind, works) => {
    const broken = () => vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValueOnce(new Error('broken'));
    const answers = [POSTER, works, { ...POSTER, url: '/images/bad.png' }, works];
    const answer = globalThis.fetch;
    vi.stubGlobal('fetch', (path: string, init: RequestInit) => {
      if (path.endsWith('/next')) item = answers.shift()!;
      return answer(path, init);
    });
    broken();
    await open();
    expect(reads('next')).toBe(2);
    if (kind === 'cached trailer') await find('video').trigger('playing');
    if (kind === 'YouTube trailer') youTube.onStateChange({ data: 1 });
    broken();
    await send({ type: 'command', command: 'next' });
    expect(reads('next')).toBe(4);
  });

  it('a trailer that YouTube refuses is skipped', async () => {
    item = { ...TRAILER, cached_url: null };
    await open();
    youTube.onError();
    await seconds(0);
    expect(reads('next')).toBe(2);
  });

  it('an empty library, until there is something', async () => {
    item = { type: 'empty' };
    await open();
    expect(find('empty').text()).toContain('Nothing to show yet');
    item = POSTER;
    await seconds(60);
    expect(find('empty').exists()).toBe(false);
    expect(find('still').exists()).toBe(true);
  });
});

describe('events', () => {
  it('next: the next item now, and a full interval for it', async () => {
    await open();
    await seconds(200);
    item = { ...POSTER, url: '/images/b.png' };
    await send({ type: 'command', command: 'next' });
    expect(find('still').attributes('src')).toBe('/images/b.png');
    expect(reads('next')).toBe(2);
    await seconds(299);
    expect(reads('next')).toBe(2);
    await seconds(1);
    expect(reads('next')).toBe(3);
  });

  it('config: reads it again and turns the page', async () => {
    await open();
    config = { ...config, rotation: 90 };
    await send({ type: 'config' });
    const style = find('screen').attributes('style');
    expect(style).toContain('rotate(90deg)');
    expect(style).toContain('width: 100vh');
    expect(reads('next')).toBe(1);
  });

  it('display: pauses the video and plays on', async () => {
    item = TRAILER;
    await open();
    await send({ type: 'display', on: false });
    expect(pause).toHaveBeenCalledOnce();
    expect(play).toHaveBeenCalledOnce();
    await send({ type: 'display', on: true });
    expect(play).toHaveBeenCalledTimes(2);
    expect(reads('next')).toBe(1);
  });

  it('display: beats an older /config answer that is still on its way', async () => {
    item = TRAILER;
    await open();
    const answers: ((r: Response) => void)[] = [];
    answerConfig = () => new Promise((resolve) => answers.push(resolve));
    await seconds(30);
    await send({ type: 'display', on: false });
    answers[0]!(json({ ...config, display_on: true }));
    await flushPromises();
    expect(play).toHaveBeenCalledOnce();
    answers[1]!(json({ ...config, display_on: false }));
    await flushPromises();
    expect(play).toHaveBeenCalledOnce();
  });

  it('survives an event it does not know', async () => {
    await open();
    stream().onmessage!({ data: 'not json' });
    await send({ type: 'later' } as unknown as KioskEvent);
    expect(find('still').exists()).toBe(true);
  });
});

describe('/config', () => {
  it('is read every 30 s while the stream is open', async () => {
    await open();
    const before = reads('config');
    for (let i = 1; i <= 4; i++) {
      await seconds(29);
      expect(reads('config')).toBe(before + i - 1);
      await seconds(1);
      expect(reads('config')).toBe(before + i);
    }
  });

  it('is read again when the stream opens, for a change just before that', async () => {
    await open({ connected: false });
    config = { ...config, rotation: 90 };
    stream().onopen!();
    await seconds(0);
    expect(find('screen').attributes('style')).toContain('rotate(90deg)');
  });

  it('pauses and resumes with display_on, from every answer', async () => {
    item = TRAILER;
    await open();
    config = { ...config, display_on: false };
    await seconds(30);
    expect(pause).toHaveBeenCalledOnce();
    config = { ...config, display_on: true };
    await seconds(30);
    expect(play).toHaveBeenCalledTimes(2);
  });

  it('shows nothing on a display that is off when the page loads', async () => {
    config.display_on = false;
    await open();
    await seconds(20);
    expect(reads('next')).toBe(0);
    config = { ...config, display_on: true };
    await seconds(30);
    expect(reads('next')).toBe(1);
  });

  it('resumes after a reconnect, when the event for it was missed', async () => {
    item = TRAILER;
    await open();
    await send({ type: 'display', on: false });
    stream().onerror!();
    config = { ...config, display_on: true };
    await seconds(1);
    expect(play).toHaveBeenCalledTimes(2);
  });
});

describe('the connection', () => {
  it('is made again after longer and longer pauses, and read again from the start', async () => {
    await open();
    expect(find('connection').classes()).toContain('online');
    stream().onerror!();
    await seconds(0);
    expect(stream().closed).toBe(true);
    expect(find('connection').classes()).not.toContain('online');
    answerConfig = () => new Response('Bad Gateway', { status: 502 });
    const before = reads('config');
    for (const [i, wait] of [1, 2, 4, 8, 16, 30, 30].entries()) {
      await seconds(wait - 0.5);
      expect(reads('config')).toBe(before + i);
      await seconds(0.5);
      expect(reads('config')).toBe(before + i + 1);
    }
    expect(FakeEventSource.all).toHaveLength(1);
    answerConfig = () => json(config);
    await seconds(30);
    expect(FakeEventSource.all).toHaveLength(2);
    const nexts = reads('next');
    item = { ...POSTER, url: '/images/b.png' };
    stream().onopen!();
    await seconds(0);
    expect(reads('next')).toBe(nexts + 1);
    expect(find('still').attributes('src')).toBe('/images/b.png');
    expect(find('connection').classes()).toContain('online');
  });

  it('gives up on an answer that never comes', async () => {
    await open();
    answerConfig = () => new Promise(() => {});
    vi.stubGlobal('fetch', (_: string, init: RequestInit) => {
      return new Promise((_resolve, reject) => {
        init.signal!.addEventListener('abort', () => reject(new Error('aborted')));
      });
    });
    await seconds(44);
    expect(stream().closed).toBe(false);
    await seconds(1);
    expect(stream().closed).toBe(true);
  });

  it.each([
    [401, `/kiosk/?frame=7#t=${TOKEN}`, "The server doesn't accept this frame"],
    [401, '/kiosk/?frame=7', 'Not signed in'],
    [404, `/kiosk/?frame=7#t=${TOKEN}`, "This frame doesn't exist"],
  ])('explains a %i for %s and tries again', async (status, address, title) => {
    answerConfig = () => json({ detail: 'no' }, status);
    await open({ address, connected: false });
    expect(app.get('h1').text()).toBe(title);
    expect(reads('next')).toBe(0);
    answerConfig = () => json(config);
    await seconds(60);
    expect(app.find('h1').exists()).toBe(false);
    stream().onopen!();
    await seconds(0);
    expect(find('still').exists()).toBe(true);
  });

  it('keeps the picture when a proxy answers 404 in place of the server', async () => {
    await open();
    answerConfig = () => new Response('404 page not found', { status: 404 });
    await seconds(30);
    expect(find('still').exists()).toBe(true);
  });

  it('is there before the first item, so that no event is missed', async () => {
    await open({ connected: false });
    expect(reads('next')).toBe(0);
    stream().onopen!();
    await seconds(10);
    expect(reads('next')).toBe(1);
  });

  it('is not needed for the pictures', async () => {
    await open({ connected: false });
    await seconds(3);
    expect(find('still').exists()).toBe(true);
    stream().onerror!();
    await seconds(20);
    expect(reads('next')).toBe(1);
  });

  it('asks once after a refusal, also when the display was off', async () => {
    await open();
    await send({ type: 'display', on: false });
    answerConfig = () => json({ detail: 'no' }, 401);
    await seconds(30);
    answerConfig = () => json(config);
    await seconds(60);
    stream().onopen!();
    await seconds(10);
    expect(reads('next')).toBe(2);
  });

  it('is not made without a frame', async () => {
    await open({ address: '/kiosk/', connected: false });
    expect(app.get('h1').text()).toBe('No frame selected');
    expect(calls).toHaveLength(0);
  });

  it('ends with the page', async () => {
    await open();
    app.unmount();
    const before = calls.length;
    await seconds(3600);
    expect(stream().closed).toBe(true);
    expect(calls).toHaveLength(before);
  });
});