<script setup lang="ts">
import { ref } from 'vue';
import { RouterView, useRouter } from 'vue-router';

import UiButton from './components/ui/UiButton.vue';
import UiConfirm from './components/ui/UiConfirm.vue';
import UiToasts from './components/ui/UiToasts.vue';
import { useSessionStore } from './stores/session';

const session = useSessionStore();
const router = useRouter();
const retrying = ref(false);

/**
 * The first load failed, so the guards let the navigation through without
 * knowing the session. Ask again, and run them again before showing any view.
 */
async function retry() {
  retrying.value = true;
  await session.load();
  if (session.loaded) {
    const { path, query, hash } = router.currentRoute.value;
    await router.replace({ path, query, hash, force: true });
  }
  retrying.value = false;
}
</script>

<template>
  <RouterView v-if="session.loaded && !retrying" />
  <main
    v-else-if="session.loadError"
    class="shell"
  >
    <section
      class="card"
      data-test="unreachable"
    >
      <h1>Can't load FrameIT</h1>
      <p>{{ session.loadError }}</p>
      <UiButton
        variant="primary"
        :busy="retrying"
        @click="retry"
      >
        Try again
      </UiButton>
    </section>
  </main>
  <p
    v-else
    class="shell muted"
  >
    Loading…
  </p>
  <UiConfirm />
  <UiToasts />
</template>
