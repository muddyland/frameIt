<script setup lang="ts">
import type { Frame } from '../api/types';
import { frameName } from '../frame';
import EnrollmentForm from './EnrollmentForm.vue';
import UiModal from './ui/UiModal.vue';

/** `frame` null: a new frame. The form is its own component, so closing the dialog drops the token. */
defineProps<{ open: boolean; frame: Frame | null }>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <UiModal
    wide
    :open="open"
    :title="frame ? `Re-enroll ${frameName(frame)}` : 'Add a frame'"
    data-test="enrollment-dialog"
    @close="emit('close')"
  >
    <EnrollmentForm
      :frame-id="frame?.id ?? null"
      @close="emit('close')"
    />
  </UiModal>
</template>
