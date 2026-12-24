import { flushPromises, mount } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { YouTubePlayer } from './youtube';

type Events = { onReady(): void; onStateChange(e: { data: number }): void; onError(): void };

const player = {
  playVideo: vi.fn(),
  pauseVideo: vi.fn(),
  destroy: vi.fn(),
  getDuration: () => 90,
  getCurrentTime: () => 10,
} satisfies YouTubePlayer;
let made: { iframe: HTMLIFrameElement; events: Events }[];
let script: HTMLScriptElement | null;
let scripts: number;

const YT = {
  Player: function (iframe: HTMLIFrameElement, options: { events: Events }) {
    made.push({ iframe, events: options.events });
    return player;
  },
};

function apiLoaded() {
  window.YT = YT as unknown as Window['YT'];
  window.onYouTubeIframeAPIReady!();
}

/** YouTube's loader has run, but the player script behind it hasn't. As with its `var YT`, this can't be deleted. */
function loaderRan() {
  Object.defineProperty(window, 'YT', { value: { loading: 1 }, writable: true, enumerable: true, configurable: false });
}

/** A fresh module each time, because it remembers that the script is loaded. */
async function open(paused = false) {
  vi.resetModules();
  const { default: TrailerYouTube } = await import('./TrailerYouTube.vue');
  return mount(TrailerYouTube, { props: { videoId: 'HOfdboHvshg', paused }, attachTo: document.body });
}

beforeEach(() => {
  made = [];
  script = null;
  scripts = 0;
  vi.clearAllMocks();
  // Neither the script nor the iframe gets into the document: a test must not
  // contact YouTube.
  vi.spyOn(Element.prototype, 'append').mockImplementation((node) => {
    if (!(node instanceof HTMLScriptElement)) return;
    script = node;
    scripts++;
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  window.YT = undefined;
  document.body.innerHTML = '';
});

describe('TrailerYouTube', () => {
  it('sends YouTube a referrer, starts muted, and reports what the player says', async () => {
    const w = await open();
    expect(script!.src).toBe('https://www.youtube.com/iframe_api');
    apiLoaded();
    await flushPromises();
    const { iframe, events } = made[0]!;
    expect(iframe.src).toMatch(/^https:\/\/www\.youtube\.com\/embed\/HOfdboHvshg\?.*mute=1/);
    expect(iframe.referrerPolicy).toBe('strict-origin-when-cross-origin');
    events.onReady();
    events.onStateChange({ data: 1 });
    expect(w.emitted('started')).toHaveLength(1);
    expect(w.emitted('remaining')).toEqual([[null], [80]]);
    events.onStateChange({ data: 2 });
    expect(w.emitted('ended')).toBeUndefined();
    events.onStateChange({ data: 0 });
    expect(w.emitted('ended')).toHaveLength(1);
    events.onError();
    expect(w.emitted('failed')).toHaveLength(1);
    w.unmount();
    expect(player.destroy).toHaveBeenCalledOnce();
  });

  it('pauses only once the player is ready', async () => {
    const w = await open();
    apiLoaded();
    await flushPromises();
    await w.setProps({ paused: true });
    expect(player.pauseVideo).not.toHaveBeenCalled();
    made[0]!.events.onReady();
    expect(player.pauseVideo).toHaveBeenCalledOnce();
    await w.setProps({ paused: false });
    expect(player.playVideo).toHaveBeenCalledOnce();
    w.unmount();
  });

  it('fails without YouTube, and makes no player after it is gone', async () => {
    const offline = await open();
    script!.onerror!(new Event('error'));
    await flushPromises();
    expect(offline.emitted('failed')).toHaveLength(1);
    offline.unmount();

    const gone = await open();
    gone.unmount();
    apiLoaded();
    await flushPromises();
    expect(made).toHaveLength(0);
  });

  describe('when the player script behind the loader never comes', () => {
    /** The first load has just reached its time limit. */
    async function timedOut() {
      vi.useFakeTimers();
      const w = await open();
      const { loadYouTube, SCRIPT_SECONDS } = await import('./youtube');
      loaderRan();
      await vi.advanceTimersByTimeAsync(SCRIPT_SECONDS * 1000 - 1);
      expect(w.emitted('failed')).toBeUndefined();
      await vi.advanceTimersByTimeAsync(1);
      return { w, loadYouTube };
    }

    it('fails once, and loads it again for the next trailer', async () => {
      const { w, loadYouTube } = await timedOut();
      expect(w.emitted('failed')).toHaveLength(1);
      expect(scripts).toBe(1);

      const again = loadYouTube();
      expect(scripts).toBe(2);
      // Or the loader would take itself for already running, and do nothing.
      expect(window.YT).toBeUndefined();
      apiLoaded();
      expect(await again).toBe(YT);
      expect(vi.getTimerCount()).toBe(0);
      expect(await loadYouTube()).toBe(YT);
      expect(scripts).toBe(2);
      expect(w.emitted('failed')).toHaveLength(1);
    });

    it('uses a player that came after the time limit', async () => {
      const { loadYouTube } = await timedOut();
      apiLoaded();
      expect(await loadYouTube()).toBe(YT);
      expect(scripts).toBe(1);
    });

    it('keeps the second attempt when the first one reports an error late', async () => {
      vi.useFakeTimers();
      await open();
      const { loadYouTube, SCRIPT_SECONDS } = await import('./youtube');
      const first = script!;
      await vi.advanceTimersByTimeAsync(SCRIPT_SECONDS * 1000);
      const second = loadYouTube();
      first.onerror?.(new Event('error'));
      expect(loadYouTube()).toBe(second);
      expect(scripts).toBe(2);
      apiLoaded();
      expect(await second).toBe(YT);
    });

    it('stops the clock when the loader itself fails', async () => {
      vi.useFakeTimers();
      const w = await open();
      script!.onerror!(new Event('error'));
      await flushPromises();
      expect(w.emitted('failed')).toHaveLength(1);
      expect(vi.getTimerCount()).toBe(0);
    });
  });
});
