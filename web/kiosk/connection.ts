/**
 * Keeps the event stream open and `/config` fresh.
 *
 * One cycle: read `/config`, open the stream, read `/config` again (a change
 * between the two would go unnoticed), then every 30 s. Whatever fails ends
 * the cycle, and a new one starts after a pause. The browser's own reconnect
 * isn't used: it gives up for good on any answer but 200, such as the 502 of a
 * reverse proxy while the server restarts.
 */
import { Refused, type KioskApi, type KioskConfig, type KioskEvent } from './api';

/**
 * This is what keeps the frame online in the admin UI, which calls it offline
 * after 60 s without a request (#42).
 */
export const CONFIG_EVERY_MS = 30_000;
const RETRY_MAX_MS = 30_000;
/** Refused: only an administrator can change that, so there is no hurry. */
const REFUSED_RETRY_MS = 60_000;

export interface ConnectionHandlers {
  config(config: KioskConfig): void;
  event(event: KioskEvent): void;
  /** The stream is open: from here on, no event is missed. */
  open(): void;
  /** Something failed. It is tried again without being asked. */
  down(reason: unknown): void;
}

export interface Connection {
  /** Reads `/config` now. */
  refresh(): void;
  stop(): void;
}

export function connect(api: KioskApi, on: ConnectionHandlers): Connection {
  let stream: EventSource | null = null;
  let reading: AbortController | null = null;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let poll: ReturnType<typeof setInterval> | undefined;
  let failures = 0;

  function close() {
    reading?.abort();
    reading = null;
    clearTimeout(retry);
    clearInterval(poll);
    stream?.close();
    stream = null;
  }

  function lost(reason: unknown) {
    close();
    const wait = Math.min(1000 * 2 ** failures, RETRY_MAX_MS);
    failures++;
    retry = setTimeout(cycle, reason instanceof Refused ? REFUSED_RETRY_MS : wait);
    on.down(reason);
  }

  /** Whether `/config` was read. Not if it failed, or a newer read replaced this one. */
  async function read(): Promise<boolean> {
    reading?.abort();
    const mine = (reading = new AbortController());
    try {
      const config = await api.config(mine.signal);
      if (reading !== mine) return false;
      reading = null;
      on.config(config);
      return true;
    } catch (e) {
      if (reading === mine) lost(e);
      return false;
    }
  }

  async function cycle() {
    if (await read()) listen();
  }

  function listen() {
    const mine = (stream = new EventSource(api.eventsUrl));
    // From now and not from `onopen`: a proxy that holds the stream's start back
    // must not make the frame look offline.
    poll = setInterval(async () => {
      // Not when the stream opens: one that keeps dying young is a failure too.
      if (await read()) failures = 0;
    }, CONFIG_EVERY_MS);
    mine.onopen = () => {
      if (stream !== mine) return;
      void read();
      on.open();
    };
    mine.onmessage = (message: MessageEvent<string>) => {
      if (stream !== mine) return;
      let event: KioskEvent;
      try {
        event = JSON.parse(message.data) as KioskEvent;
      } catch {
        return;
      }
      on.event(event);
      // An answer that is on its way may be older than this event.
      if (event.type === 'display' && reading) void read();
    };
    mine.onerror = () => {
      if (stream === mine) lost(new Error('the event stream ended'));
    };
  }

  void cycle();
  return { refresh: () => void read(), stop: close };
}