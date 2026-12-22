<script setup lang="ts">
import { parseKioskLocation } from './location';

const kiosk = parseKioskLocation(window.location);
</script>

<template>
  <main class="shell">
    <section class="card">
      <h1>FrameIT</h1>
      <p
        v-if="kiosk.frameId !== null"
        data-test="frame"
      >
        Frame {{ kiosk.frameId }}
      </p>
      <p
        v-else
        class="muted"
        data-test="frame"
      >
        No frame selected.
      </p>
    </section>
  </main>
</template>
