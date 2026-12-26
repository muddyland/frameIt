/**
 * What is on the screen, and when the next thing comes.
 *
 * Every item gets a new `key`, and the views name it in everything they report.
 * A report counts only for the item on screen, and only once: a video that
 * fails both fires `error` and rejects `play()`, and advancing twice would skip
 * an item and write two rows of history.
 */
import { readonly, ref, shallowRef } from 'vue';

import type { Item } from './api';

export interface Shown {
  key: number;
  item: Item;
}

/**
 * Now playing is read again at this pace, whatever the frame's interval: when
 * its source goes silent, nothing but the next read says that it is over.
 */
export const NOW_PLAYING_SECONDS = 15;
/** How long past its end a video may be silent before the watchdog moves on. */
export const WATCHDOG_GRACE_SECONDS = 20;
/** The watchdog for a video that loaded but doesn't say how long it is. Room for ads on YouTube. */
export const UNKNOWN_LENGTH_SECONDS = 900;
/** The watchdog for a player that doesn't load at all, such as YouTube without internet access. */
export const LOAD_SECONDS = 60;
/** In a preview, how long a trailer that isn't cached shows its picture. */
export const PREVIEW_STILL_SECONDS = 15;
/** With nothing to show, look again at least this often: the first poster should not take a day to appear. */
export const EMPTY_SECONDS = 60;
/** Between attempts to read `/next`. A connection that comes back ends the wait. */
const RETRY_SECONDS = [30, 60, 120, 240, 300];
const FAILED_MAX_SECONDS = 60;

export function createPlayer(fetchNext: (signal: AbortSignal) => Promise<Item>) {
  const shown = shallowRef<Shown | null>(null);
  /** The display is off. */
  const paused = ref(false);

  let timer: ReturnType<typeof setTimeout> | undefined;
  let request: AbortController | null = null;
  let key = 0;
  /** The item on screen has had its turn. */
  let done = true;
  /** Resuming needs a new item, not the one on screen. */
  let stale = true;
  let interval = 60;
  let shownAt = 0;
  let watchdog = LOAD_SECONDS;
  /** `/next` reads that failed in a row. */
  let errors = 0;
  /** Items in a row that couldn't be shown. */
  let failures = 0;

  function dwell(item: Item): number {
    if (item.type === 'now_playing') return NOW_PLAYING_SECONDS;
    return item.type === 'empty' ? Math.min(interval, EMPTY_SECONDS) : interval;
  }

  function after(seconds: number, then: () => void) {
    clearTimeout(timer);
    timer = setTimeout(then, seconds * 1000);
  }

  function halt() {
    clearTimeout(timer);
    request?.abort();
    request = null;
  }

  /** Asks the server for the next item now. While the display is off, once it is on again. */
  async function next() {
    halt();
    done = true;
    if (paused.value) {
      stale = true;
      return;
    }
    const mine = (request = new AbortController());
    try {
      const item = await fetchNext(mine.signal);
      if (request !== mine) return;
      request = null;
      errors = 0;
      show(item);
    } catch {
      if (request !== mine) return;
      request = null;
      const wait = RETRY_SECONDS[Math.min(errors, RETRY_SECONDS.length - 1)]!;
      errors++;
      after(wait, next);
    }
  }

  function show(item: Item) {
    done = false;
    stale = false;
    shownAt = Date.now();
    shown.value = { key: ++key, item };
    if (item.type === 'trailer') guard(LOAD_SECONDS);
    else after(dwell(item), next);
  }

  /** A trailer's only way forward is its end event. If that never comes, this does. */
  function guard(seconds: number) {
    watchdog = seconds;
    if (paused.value) return;
    const mine = key;
    after(seconds, () => {
      console.warn(`[frameit] the trailer didn't end in time (${Math.round(seconds)} s)`);
      ended(mine);
    });
  }

  const current = (of: number) => of === key && !done;

  /** The view shows it: the picture is there, or the video plays. */
  function started(of: number) {
    if (current(of)) failures = 0;
  }

  /** The video has loaded and has this long to go; `null` when it doesn't say. */
  function remaining(of: number, seconds: number | null) {
    if (current(of)) guard(seconds === null ? UNKNOWN_LENGTH_SECONDS : seconds + WATCHDOG_GRACE_SECONDS);
  }

  function ended(of: number) {
    if (current(of)) void next();
  }

  /**
   * It can't be shown. One bad file is skipped at once. If the next ones fail
   * as well, wait: a library of nothing else would otherwise be asked for and
   * rejected many times a second.
   */
  function failed(of: number) {
    if (!current(of)) return;
    failures++;
    if (failures === 1 || paused.value) {
      void next();
      return;
    }
    done = true;
    after(Math.min(5 * 2 ** (failures - 2), FAILED_MAX_SECONDS), next);
  }

  function setDisplay(on: boolean) {
    if (on !== paused.value) return;
    paused.value = !on;
    if (on) {
      if (stale) void next();
      else guard(watchdog);
      return;
    }
    // Only a trailer that is still playing goes on where it stopped.
    if (done || shown.value?.item.type !== 'trailer') stale = true;
    halt();
  }

  /** The frame's interval. Counts for the item on screen too, from when it appeared. */
  function setIntervalSeconds(seconds: number) {
    if (seconds === interval) return;
    interval = seconds;
    const item = shown.value?.item;
    if (paused.value || done || !item || item.type === 'trailer') return;
    after(Math.max(0, dwell(item) - (Date.now() - shownAt) / 1000), next);
  }

  /**
   * The event stream is open, and nobody knows what it would have said before. A
   * trailer that is playing may finish; anything else could stay for up to a day.
   */
  function catchUp() {
    if (done || shown.value?.item.type !== 'trailer') void next();
  }

  /** Clears the screen and stops asking, until `next`. */
  function stop() {
    halt();
    done = true;
    stale = true;
    paused.value = false;
    shown.value = null;
  }

  return {
    shown: readonly(shown) as Readonly<typeof shown>,
    paused: readonly(paused),
    next: () => void next(),
    started,
    remaining,
    ended,
    failed,
    setDisplay,
    setIntervalSeconds,
    catchUp,
    stop,
  };
}

export type Player = ReturnType<typeof createPlayer>;