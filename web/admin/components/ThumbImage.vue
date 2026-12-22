<script setup lang="ts">
import { ref } from 'vue';

/**
 * A thumbnail, or the slot when there is none or it doesn't load (a deleted
 * file, no internet for a YouTube thumbnail). Give it a `:key` of the URL so a
 * new picture gets a new try.
 */
defineProps<{ src: string | null | undefined }>();
const failed = ref(false);
</script>

<template>
  <img
    v-if="src && !failed"
    :src="src"
    alt=""
    loading="lazy"
    @error="failed = true"
  >
  <slot v-else />
</template>
