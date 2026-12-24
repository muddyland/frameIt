<script setup lang="ts">
import type { Frame } from '../api/types';
import { frameName } from '../frame';
import ConfigureFrameForm from './ConfigureFrameForm.vue';
import UiModal from './ui/UiModal.vue';

/** The form is its own component, so each opening starts from the frame as it is then. */
defineProps<{ frame: Frame | null }>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <UiModal
    wide
    :open="frame !== null"
    :title="frame ? `Configure: ${frameName(frame)}` : ''"
    data-test="configure-dialog"
    @close="emit('close')"
  >
    <ConfigureFrameForm
      v-if="frame"
      :key="frame.id"
      :frame="frame"
      @close="emit('close')"
    />
  </UiModal>
</template>
