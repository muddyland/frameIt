import { computed, onScopeDispose, ref } from 'vue';

import { ApiError } from './api/client';
import { minutesSeconds } from './format';

/**
 * Submit state for the three password forms: busy, the error to show, and the
 * wait after a 429 (the server locks an address out after ten bad passwords).
 */
export function usePasswordForm() {
  const busy = ref(false);
  const message = ref('');
  /** Seconds until the server takes another attempt. */
  const wait = ref(0);
  let until = 0;
  let timer: ReturnType<typeof setInterval> | undefined;

  const error = computed(() =>
    wait.value > 0
      ? `Too many failed attempts. Try again in ${minutesSeconds(wait.value)}.`
      : message.value,
  );

  // From a deadline, not by counting ticks: a phone pauses timers when locked.
  function tick() {
    wait.value = Math.max(0, Math.ceil((until - Date.now()) / 1000));
    if (wait.value === 0) stop();
  }

  function stop() {
    clearInterval(timer);
    timer = undefined;
  }

  function lockFor(seconds: number) {
    until = Date.now() + seconds * 1000;
    stop();
    timer = setInterval(tick, 1000);
    tick();
  }

  /** Runs `send` unless busy or locked out; true if it succeeded. */
  async function submit(send: () => Promise<void>): Promise<boolean> {
    if (busy.value || wait.value > 0) return false;
    busy.value = true;
    message.value = '';
    try {
      await send();
      return true;
    } catch (e) {
      if (e instanceof ApiError && e.status === 429 && e.retryAfter) lockFor(e.retryAfter);
      else message.value = sentence(e instanceof Error ? e.message : String(e));
      return false;
    } finally {
      busy.value = false;
    }
  }

  onScopeDispose(stop);
  return { busy, error, wait, submit };
}

/** The API's details are lower-case fragments ("passwords do not match"). */
function sentence(s: string): string {
  const t = s.charAt(0).toUpperCase() + s.slice(1);
  return /[.!?]$/.test(t) ? t : `${t}.`;
}
