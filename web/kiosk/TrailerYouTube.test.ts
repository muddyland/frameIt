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

/** A fresh module each time, because it remembers that the script is loaded. */
async function open(paused = false) {
  vi.resetModules();
  const { default: TrailerYouTube } = await import('./TrailerYouTube.vue');
  return mount(TrailerYouTube, { props: { videoId: 'HOfdboHvshg', paused }, attachTo: document.body });
}

beforeEach(() => {
  made = [];
  script = null;
  vi.clearAllMocks();
  // Neither the script nor the iframe gets into the document: a test must not
  // contact YouTube.
  vi.spyOn(Element.prototype, 'append').mockImplementation((node) => {
    if (node instanceof HTMLScriptElement) script = node;
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  delete window.YT;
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
});