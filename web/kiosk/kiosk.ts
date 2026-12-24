/** One frame's kiosk: the connection to the server drives the player. */
import { ref } from 'vue';

import { kioskApi, Refused, type KioskEvent } from './api';
import { connect } from './connection';
import { reloadKiosk } from './location';
import { createPlayer } from './player';

export function startKiosk(frameId: number, token: string | null) {
  const api = kioskApi(frameId, token);
  const player = createPlayer(api.next);
  const rotation = ref(0);
  const online = ref(true);
  /** Why the server refuses this page, if it does. */
  const refused = ref<Refused['status'] | null>(null);
  let running = false;
  /** Nothing has failed since the first `/next`, so no event can have been missed. */
  let unbroken = false;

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
        player.setDisplay(event.on);
        break;
    }
  }

  const connection = connect(api, {
    config(config) {
      online.value = true;
      refused.value = null;
      rotation.value = config.rotation;
      player.setIntervalSeconds(config.interval_seconds);
      player.setDisplay(config.display_on);
      // Doesn't wait for the stream: posters change without it, too.
      if (running) return;
      running = true;
      unbroken = true;
      player.next();
    },
    event: onEvent,
    open() {
      if (!unbroken) player.catchUp();
      unbroken = true;
    },
    down(reason) {
      online.value = false;
      unbroken = false;
      if (!(reason instanceof Refused)) return;
      refused.value = reason.status;
      running = false;
      player.stop();
    },
  });

  function stop() {
    connection.stop();
    player.stop();
  }

  return { player, rotation, online, refused, stop };
}