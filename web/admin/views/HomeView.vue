<script setup lang="ts">
import { onMounted } from 'vue';

import { useHealthStore } from '../stores/health';

const health = useHealthStore();
onMounted(() => {
  void health.load();
});
</script>

<template>
  <section class="card">
    <h1>FrameIT</h1>
    <p>Admin UI placeholder.</p>
    <p
      class="muted"
      data-test="version"
    >
      <template v-if="health.version">
        Server {{ health.version }}
      </template>
      <template v-else-if="health.error">
        Server unreachable
      </template>
      <template v-else>
        Checking server…
      </template>
    </p>
  </section>
</template>
