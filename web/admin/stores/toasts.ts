import { defineStore } from 'pinia';
import { ref } from 'vue';

import { ApiError } from '../api/client';

export type ToastKind = 'success' | 'error' | 'info';

export interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
}

/** Errors stay longer: they have to be read, not just noticed. */
const LIFETIME_MS: Record<ToastKind, number> = { success: 4000, info: 5000, error: 9000 };

export const useToastStore = defineStore('toasts', () => {
  const items = ref<Toast[]>([]);
  let nextId = 1;

  function show(kind: ToastKind, text: string) {
    const id = nextId++;
    items.value.push({ id, kind, text });
    setTimeout(() => dismiss(id), LIFETIME_MS[kind]);
  }

  function dismiss(id: number) {
    items.value = items.value.filter((t) => t.id !== id);
  }

  /**
   * Shows a failed action. Quiet for a 401, which already sends the user to
   * the login page with a notice, and for a request the UI itself aborted.
   * `text` replaces the error's own message.
   */
  function failure(e: unknown, text = e instanceof Error ? e.message : String(e)) {
    if (e instanceof ApiError && e.status === 401) return;
    if (e instanceof Error && e.name === 'AbortError') return;
    show('error', text);
  }

  return { items, show, dismiss, failure };
});
