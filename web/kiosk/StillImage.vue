<script setup lang="ts">
/**
 * A picture that fades into the next one. Two <img> take turns: the new picture
 * is loaded and decoded in the hidden one first, so the fade never waits for it.
 */
import { ref, watch } from 'vue';

/** `turn` changes with every item, so a picture that failed is tried again. */
const props = defineProps<{ src: string | null; turn: number }>();
const emit = defineEmits<{ shown: []; failed: [] }>();

const images = ref<HTMLImageElement[]>([]);
/** Which of the two is visible, if any. */
const front = ref<0 | 1 | null>(null);

watch(
  () => [props.src, props.turn] as const,
  async ([src, turn]) => {
    if (src === null) {
      front.value = null;
      return;
    }
    // Now playing is read every few seconds: the same cover stays as it is.
    if (front.value !== null && images.value[front.value]!.getAttribute('src') === src) {
      emit('shown');
      return;
    }
    const back = front.value === 0 ? 1 : 0;
    const img = images.value[back]!;
    img.src = src;
    let ok = true;
    try {
      await img.decode();
    } catch {
      ok = false;
    }
    // Replaced while it was loading.
    if (props.src !== src || props.turn !== turn) return;
    if (ok) {
      front.value = back;
      emit('shown');
    } else {
      emit('failed');
    }
  },
  { flush: 'post', immediate: true },
);
</script>

<template>
  <img
    v-for="i in [0, 1]"
    :key="i"
    ref="images"
    class="still"
    :class="{ visible: front === i }"
    :data-test="front === i ? 'still' : undefined"
    alt=""
  >
</template>