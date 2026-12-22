import { defineStore } from 'pinia';
import { ref } from 'vue';

import { fetchHealth } from '@shared/health';

/** The server's /api/healthz, so the admin shell can show what it talks to. */
export const useHealthStore = defineStore('health', () => {
  const version = ref<string | null>(null);
  const error = ref<string | null>(null);

  async function load(fetcher: typeof fetch = fetch) {
    try {
      version.value = (await fetchHealth(fetcher)).version;
      error.value = null;
    } catch (e) {
      version.value = null;
      error.value = e instanceof Error ? e.message : String(e);
    }
  }

  return { version, error, load };
});
