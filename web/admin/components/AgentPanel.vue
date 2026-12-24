<script setup lang="ts">
import type { Frame } from '../api/types';
import { frameName } from '../frame';
import AgentDetails from './agent/AgentDetails.vue';
import UiModal from './ui/UiModal.vue';

/** The content is its own component: closing the panel unmounts it, which ends its requests. */
defineProps<{ frame: Frame | null }>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <UiModal
    wide
    :open="frame !== null"
    :title="frame ? `Agent: ${frameName(frame)}` : ''"
    data-test="agent-panel"
    @close="emit('close')"
  >
    <AgentDetails
      v-if="frame"
      :key="frame.id"
      :frame="frame"
    />
  </UiModal>
</template>
