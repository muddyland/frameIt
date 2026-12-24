<script setup lang="ts">
/** A trailer that isn't cached yet, from YouTube. */
import { onBeforeUnmount, onMounted, ref, watch } from 'vue';

import { ENDED, loadYouTube, PLAYING, youTubeFrame, type YouTubePlayer } from './youtube';

const props = defineProps<{ videoId: string; paused: boolean }>();
const emit = defineEmits<{
  started: [];
  /** Seconds to go, or `null` when YouTube doesn't say. */
  remaining: [seconds: number | null];
  ended: [];
  failed: [];
}>();

const box = ref<HTMLElement>();
let player: YouTubePlayer | null = null;
let ready = false;
let gone = false;

onMounted(async () => {
  let api;
  try {
    api = await loadYouTube();
  } catch {
    if (!gone) emit('failed');
    return;
  }
  if (gone || !box.value) return;
  const iframe = youTubeFrame(props.videoId);
  box.value.append(iframe);
  player = new api.Player(iframe, {
    events: {
      onReady() {
        ready = true;
        emit('remaining', null);
        if (props.paused) player?.pauseVideo();
      },
      // Not on a pause: YouTube also reports one for a stall.
      onStateChange({ data }) {
        if (data === ENDED) emit('ended');
        if (data !== PLAYING || !player) return;
        emit('started');
        const length = player.getDuration();
        emit('remaining', length > 0 ? length - player.getCurrentTime() : null);
      },
      onError: () => emit('failed'),
    },
  });
});

watch(
  () => props.paused,
  (paused) => {
    // The methods don't exist before that.
    if (!ready) return;
    if (paused) player?.pauseVideo();
    else player?.playVideo();
  },
);

onBeforeUnmount(() => {
  gone = true;
  try {
    player?.destroy();
  } catch {
    // It throws if its iframe never loaded. The iframe goes with this element.
  }
});
</script>

<template>
  <div
    ref="box"
    class="trailer"
    data-test="youtube"
  />
</template>
