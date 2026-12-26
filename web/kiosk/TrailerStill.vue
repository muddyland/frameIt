<script setup lang="ts">
/**
 * A trailer that isn't cached yet, in an administrator's preview: its picture for
 * a few seconds. YouTube's player needs a script of theirs on this page, and here
 * that script would run with the administrator's session (#59).
 */
import { onBeforeUnmount, onMounted } from 'vue';

import { PREVIEW_STILL_SECONDS } from './player';

defineProps<{ videoId: string }>();
const emit = defineEmits<{ started: []; ended: [] }>();

let timer: ReturnType<typeof setTimeout> | undefined;
onMounted(() => {
  emit('started');
  timer = setTimeout(() => emit('ended'), PREVIEW_STILL_SECONDS * 1000);
});
onBeforeUnmount(() => clearTimeout(timer));
</script>

<template>
  <img
    class="trailer"
    data-test="trailer-still"
    :src="`https://i.ytimg.com/vi/${encodeURIComponent(videoId)}/hqdefault.jpg`"
    alt=""
  >
</template>
