import { defineStore } from 'pinia';
import { ref } from 'vue';

export interface ConfirmRequest {
  title: string;
  message: string;
  /** What the button does: "Reboot", not "OK". */
  action: string;
  danger?: boolean;
}

/** `if (await confirm.ask({…}))`. UiConfirm, mounted once in App.vue, shows it. */
export const useConfirmStore = defineStore('confirm', () => {
  const current = ref<ConfirmRequest | null>(null);
  let resolve: ((ok: boolean) => void) | null = null;

  function ask(request: ConfirmRequest): Promise<boolean> {
    // A question that gets replaced was never agreed to.
    answer(false);
    current.value = request;
    return new Promise((r) => {
      resolve = r;
    });
  }

  function answer(ok: boolean) {
    const r = resolve;
    resolve = null;
    current.value = null;
    r?.(ok);
  }

  return { current, ask, answer };
});
