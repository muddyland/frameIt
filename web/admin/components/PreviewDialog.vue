<script setup lang="ts">
import type { PreviewItem } from '../preview';
import UiModal from './ui/UiModal.vue';

/** One poster in full, or one trailer with sound and controls. */
defineProps<{ item: PreviewItem | null }>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <UiModal
    wide
    dismissable
    :open="item !== null"
    :title="item?.title ?? ''"
    data-test="preview-dialog"
    @close="emit('close')"
  >
    <template v-if="item?.kind === 'poster'">
      <p
        v-if="item.above"
        class="banner"
      >
        {{ item.above }}
      </p>
      <img
        class="media"
        :src="item.url"
        :alt="item.title"
        data-test="preview-image"
      >
      <p
        v-if="item.below"
        class="banner"
      >
        {{ item.below }}
      </p>
    </template>
    <template v-else-if="item">
      <!-- Closing the dialog removes the element, which stops it. -->
      <video
        v-if="item.videoUrl"
        class="media"
        :src="item.videoUrl"
        controls
        autoplay
        playsinline
        data-test="preview-video"
      />
      <template v-else>
        <img
          class="media"
          :src="item.thumbUrl"
          alt=""
        >
        <!-- Not played here: the admin pages allow nothing from other sites. -->
        <p
          class="muted note"
          data-test="preview-uncached"
        >
          The server hasn't downloaded this trailer yet.
          <a
            :href="`https://youtu.be/${item.youtubeId}`"
            target="_blank"
            rel="noopener noreferrer"
          >Watch it on YouTube</a>
        </p>
      </template>
    </template>
  </UiModal>
</template>

<style scoped>
.media {
  display: block;
  max-width: 100%;
  /* Room for the title and the two banner lines, so nothing has to scroll. */
  max-height: calc(100dvh - 13rem);
  margin: 0 auto;
  border-radius: var(--radius-s);
  background: #000;
}

video.media {
  width: 100%;
}

.banner {
  margin: 0.6rem 0;
  font-weight: 600;
  letter-spacing: 0.05em;
  text-align: center;
  text-transform: uppercase;
  overflow-wrap: anywhere;
}

.note {
  margin: 0.75rem 0 0;
  text-align: center;
}
</style>
