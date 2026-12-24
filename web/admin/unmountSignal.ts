import { onBeforeUnmount } from 'vue';

/** A signal that aborts when the calling component goes away. Call it in `setup`. */
export function unmountSignal(): AbortSignal {
  const controller = new AbortController();
  onBeforeUnmount(() => controller.abort());
  return controller.signal;
}
