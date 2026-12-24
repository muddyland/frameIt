/** One frame's kiosk: the connection to the server drives the player. */
import { ref } from 'vue';

import { kioskApi, Refused, type KioskEvent } from './api';
import { connect } from './connection';
import { reloadKiosk } from './location';
import { createPlayer } from './player';

/**
 * The first item waits this long for the event stream. Asked for earlier, it
 * could miss an event: music that starts just then would stay unnoticed for a
 * whole interval.
 */
export const STREAM_WAIT_MS = 3000;

export function startKiosk(frameId: number, token: string | null) {
  const api = kioskApi(frameId, token);
  const player = createPlayer(api.next);
  const rotation = ref(0);
  const online = ref(true);
  /** Why the server refuses this page, if it does. */
  const refused = ref<Refused['status'] | null>(null);
  /** The frame's display is not the one a preview is on. */
  const setDisplay = (on: boolean) => player.setDisplay(on || token === null);
  let running = false;
  let first: ReturnType<typeof setTimeout> | undefined;

  function onEvent(event: KioskEvent) {
    switch (event.type) {
      case 'command':
        if (event.command === 'next') player.next();
        else if (event.command === 'refresh') reloadKiosk(token);
        break;
      case 'config':
        connection.refresh();
        break;
      case 'now_playing':
        player.next();
        break;
      case 'display':
        setDisplay(event.on);
        break;
    }
  }

  const connection = connect(api, {
    config(config) {
      online.value = true;
      refused.value = null;
      rotation.value = config.rotation;
      player.setIntervalSeconds(config.interval_seconds);
      setDisplay(config.display_on);
      // Doesn't wait for the stream: posters change without it, too.
      if (running) return;
      running = true;
      // Normally the stream opens first. Something behind a proxy that blocks
      // it still gets its pictures.
      first = setTimeout(player.next, STREAM_WAIT_MS);
    },
    event: onEvent,
    open() {
      clearTimeout(first);
      player.catchUp();
    },
    down(reason) {
      online.value = false;
      if (!(reason instanceof Refused)) return;
      refused.value = reason.status;
      running = false;
      clearTimeout(first);
      player.stop();
    },
  });

  function stop() {
    connection.stop();
    clearTimeout(first);
    player.stop();
  }

  return { player, rotation, online, refused, stop };
}