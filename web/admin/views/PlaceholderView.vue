<script setup lang="ts">
import { useRoute } from 'vue-router';

import UiEmpty from '../components/ui/UiEmpty.vue';

/** Stands in for Posters and Trailers (#12), Frames (#11) and Settings (#13). */
const route = useRoute();
</script>

<template>
  <h1>{{ route.meta.title }}</h1>
  <UiEmpty
    class="gap"
    title="Not built yet"
    text="This page is coming in a later part of FrameIT v2."
  />
</template>

<style scoped>
.gap {
  margin-top: 1.5rem;
}
</style>
