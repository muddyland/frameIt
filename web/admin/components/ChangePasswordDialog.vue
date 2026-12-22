<script setup lang="ts">
import UiModal from './ui/UiModal.vue';
import ChangePasswordForm from './ChangePasswordForm.vue';

/** The form is its own component so closing the dialog drops the typed passwords. */
defineProps<{ open: boolean }>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <UiModal
    :open="open"
    title="Change password"
    @close="emit('close')"
  >
    <ChangePasswordForm @close="emit('close')" />
  </UiModal>
</template>
