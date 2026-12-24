<script setup lang="ts">
/** A cached trailer. */
import { onBeforeUnmount, onMounted, ref, watch } from 'vue';

const props = defineProps<{ src: string; paused: boolean }>();
const emit = defineEmits<{
  started: [];
  /** Seconds to go, or `null` when the file doesn't say. */
  remaining: [seconds: number | null];
  ended: [];
  failed: [];
}>();

const video = ref<HTMLVideoElement>();

function play() {
  video.value?.play().catch((e: unknown) => {
    // Pausing or removing the video before it has begun lands here as well.
    if (!(e instanceof DOMException && e.name === 'AbortError')) emit('failed');
  });
}

/** Also after a stall, so the watchdog counts from where the video really is. */
function report() {
  const v = video.value;
  if (v) emit('remaining', Number.isFinite(v.duration) && v.duration > 0 ? v.duration - v.currentTime : null);
}

function playing() {
  emit('started');
  report();
}

onMounted(() => {
  if (!props.paused) play();
});
watch(
  () => props.paused,
  (paused) => (paused ? video.value?.pause() : play()),
);
onBeforeUnmount(() => {
  // A removed <video> keeps its decoder and buffer until it is collected, and a
  // Pi 3B+ hasn't got room for two.
  const v = video.value;
  if (!v) return;
  v.pause();
  v.removeAttribute('src');
  v.load();
});
</script>

<template>
  <!-- `muted` is what lets it start without a click. -->
  <video
    ref="video"
    class="trailer"
    data-test="video"
    :src="src"
    muted
    playsinline
    preload="auto"
    @loadedmetadata="report"
    @playing="playing"
    @ended="emit('ended')"
    @error="emit('failed')"
  />
</template>
