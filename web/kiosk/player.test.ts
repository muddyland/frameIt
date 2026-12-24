import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Item } from './api';
import { createPlayer, LOAD_SECONDS, NOW_PLAYING_SECONDS, UNKNOWN_LENGTH_SECONDS } from './player';

const POSTER: Item = { type: 'poster', url: '/images/a.png', title_above: '', title_below: '' };
const TRAILER: Item = { type: 'trailer', youtube_id: 'aaaaaaaaaaa', title: 'T', cached_url: '/videos/a.mp4' };
const MUSIC: Item = { type: 'now_playing', state: 'playing', url: null, title: 'Song', artist: 'Band' };

const seconds = (n: number) => vi.advanceTimersByTimeAsync(n * 1000);

/** A player whose server always answers `item`, or fails with an Error. */
function setup(item: Item | Error) {
  const server = { item, reads: 0 };
  const player = createPlayer(async () => {
    server.reads++;
    if (server.item instanceof Error) throw server.item;
    return server.item;
  });
  const key = () => player.shown.value!.key;
  return { server, player, key };
}

async function started(item: Item | Error, interval = 300) {
  const s = setup(item);
  s.player.setIntervalSeconds(interval);
  s.player.next();
  await seconds(0);
  expect(s.server.reads).toBe(1);
  return s;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('how long an item stays', () => {
  it('a poster: the interval', async () => {
    const { server } = await started(POSTER, 300);
    await seconds(299);
    expect(server.reads).toBe(1);
    await seconds(1);
    expect(server.reads).toBe(2);
    await seconds(300);
    expect(server.reads).toBe(3);
  });

  it('a poster, when the interval changes: counted from when it appeared', async () => {
    const { server, player } = await started(POSTER, 300);
    await seconds(100);
    player.setIntervalSeconds(120);
    await seconds(19);
    expect(server.reads).toBe(1);
    await seconds(1);
    expect(server.reads).toBe(2);
    await seconds(60);
    player.setIntervalSeconds(30);
    await seconds(0);
    expect(server.reads).toBe(3);
  });

  it('now playing and an empty library are looked at sooner than a long interval', async () => {
    const music = await started(MUSIC, 86_400);
    await seconds(NOW_PLAYING_SECONDS);
    expect(music.server.reads).toBe(2);
    const empty = await started({ type: 'empty' }, 86_400);
    await seconds(60);
    expect(empty.server.reads).toBe(2);
  });

  it('a trailer: until it ends, not the interval', async () => {
    const { server, player, key } = await started(TRAILER, 10);
    player.started(key());
    player.remaining(key(), 100);
    await seconds(100);
    expect(server.reads).toBe(1);
    player.ended(key());
    await seconds(0);
    expect(server.reads).toBe(2);
  });
});

describe('the watchdog', () => {
  it('moves on 20 s after a trailer should have ended', async () => {
    const { server, player, key } = await started(TRAILER);
    player.remaining(key(), 100);
    await seconds(119);
    expect(server.reads).toBe(1);
    await seconds(1);
    expect(server.reads).toBe(2);
  });

  it('counts again when the video goes on after a stall', async () => {
    const { server, player, key } = await started(TRAILER);
    player.remaining(key(), 100);
    await seconds(90);
    player.remaining(key(), 80);
    await seconds(99);
    expect(server.reads).toBe(1);
    await seconds(1);
    expect(server.reads).toBe(2);
  });

  it('gives a video of unknown length 15 minutes, and one that never loads one', async () => {
    const unknown = await started(TRAILER);
    unknown.player.remaining(unknown.key(), null);
    await seconds(UNKNOWN_LENGTH_SECONDS - 1);
    expect(unknown.server.reads).toBe(1);
    await seconds(1);
    expect(unknown.server.reads).toBe(2);

    const dead = await started(TRAILER);
    await seconds(LOAD_SECONDS);
    expect(dead.server.reads).toBe(2);
  });
});

describe('advancing once', () => {
  it('ignores every report after the first, and those of an earlier item', async () => {
    const { server, player, key } = await started(TRAILER);
    const old = key();
    player.failed(old);
    player.failed(old);
    player.ended(old);
    await seconds(0);
    expect(server.reads).toBe(2);
    player.ended(old);
    player.remaining(old, 1);
    await seconds(30);
    expect(server.reads).toBe(2);
  });

  it('does not let the watchdog advance a trailer that has ended', async () => {
    const { server, player, key } = await started(TRAILER);
    player.remaining(key(), 10);
    server.item = POSTER;
    player.ended(key());
    await seconds(100);
    expect(server.reads).toBe(2);
  });

  it('shows only the answer to the newest request', async () => {
    const answers: ((item: Item) => void)[] = [];
    const player = createPlayer(() => new Promise((resolve) => answers.push(resolve)));
    player.next();
    player.next();
    answers[1]!(TRAILER);
    await seconds(0);
    answers[0]!(POSTER);
    await seconds(0);
    expect(player.shown.value).toEqual({ key: 1, item: TRAILER });
  });
});

describe('when something fails', () => {
  it('waits longer each time /next fails, and keeps the item on screen', async () => {
    const { server, player } = await started(POSTER, 10);
    server.item = new Error('down');
    await seconds(10);
    expect(server.reads).toBe(2);
    for (const [i, wait] of [30, 60, 120, 240, 300, 300].entries()) {
      await seconds(wait - 1);
      expect(server.reads).toBe(2 + i);
      await seconds(1);
      expect(server.reads).toBe(3 + i);
    }
    expect(player.shown.value?.item).toEqual(POSTER);
    // The connection is back: no need to wait.
    server.item = TRAILER;
    player.catchUp();
    await seconds(0);
    expect(player.shown.value?.item).toEqual(TRAILER);
  });

  it('skips one broken item at once, but does not race through a broken library', async () => {
    const { server, player, key } = await started(POSTER);
    player.failed(key());
    await seconds(0);
    expect(server.reads).toBe(2);
    for (const [i, wait] of [5, 10, 20, 40, 60, 60].entries()) {
      player.failed(key());
      await seconds(wait - 1);
      expect(server.reads).toBe(2 + i);
      await seconds(1);
      expect(server.reads).toBe(3 + i);
    }
    // One that works, and the next broken one is skipped at once again.
    player.started(key());
    player.failed(key());
    await seconds(0);
    expect(server.reads).toBe(9);
  });

  it('leaves a playing trailer alone when the connection is back', async () => {
    const trailer = await started(TRAILER);
    trailer.player.catchUp();
    const poster = await started(POSTER);
    poster.player.catchUp();
    await seconds(0);
    expect(trailer.server.reads).toBe(1);
    expect(poster.server.reads).toBe(2);
  });
});

describe('while the display is off', () => {
  it('asks for nothing, and for a new item once it is on', async () => {
    const { server, player } = await started(POSTER, 10);
    player.setDisplay(false);
    player.next();
    player.setIntervalSeconds(20);
    await seconds(3600);
    expect(server.reads).toBe(1);
    player.setDisplay(true);
    player.setDisplay(true);
    await seconds(0);
    expect(server.reads).toBe(2);
  });

  it('does not bring a poster back for another interval', async () => {
    const { server, player } = await started(POSTER, 300);
    player.setDisplay(false);
    await seconds(1);
    player.setDisplay(true);
    await seconds(0);
    expect(server.reads).toBe(2);
  });

  it('holds a trailer and its watchdog, and lets it go on', async () => {
    const { server, player, key } = await started(TRAILER);
    player.remaining(key(), 100);
    player.setDisplay(false);
    // Metadata that arrives late mustn't start the watchdog either.
    player.remaining(key(), 100);
    await seconds(3600);
    expect(server.reads).toBe(1);
    player.setDisplay(true);
    await seconds(119);
    expect(server.reads).toBe(1);
    await seconds(1);
    expect(server.reads).toBe(2);
  });

  it('drops a trailer that was told to go meanwhile', async () => {
    const { server, player } = await started(TRAILER);
    player.setDisplay(false);
    player.next();
    await seconds(0);
    expect(server.reads).toBe(1);
    player.setDisplay(true);
    await seconds(0);
    expect(server.reads).toBe(2);
  });
});
