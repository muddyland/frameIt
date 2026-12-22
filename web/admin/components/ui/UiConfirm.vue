<script setup lang="ts">
import { useConfirmStore } from '../../stores/confirm';
import UiButton from './UiButton.vue';
import UiModal from './UiModal.vue';

/** Shows what `useConfirmStore().ask()` asks. Mounted once, in App.vue. */
const confirm = useConfirmStore();
</script>

<template>
  <UiModal
    :open="confirm.current !== null"
    :title="confirm.current?.title ?? ''"
    @close="confirm.answer(false)"
  >
    <p class="message">
      {{ confirm.current?.message }}
    </p>
    <div class="actions">
      <!-- Focused when the dialog opens: Enter by reflex must not reboot a frame. -->
      <UiButton
        autofocus
        @click="confirm.answer(false)"
      >
        Cancel
      </UiButton>
      <UiButton
        :variant="confirm.current?.danger ? 'danger' : 'primary'"
        data-test="confirm"
        @click="confirm.answer(true)"
      >
        {{ confirm.current?.action }}
      </UiButton>
    </div>
  </UiModal>
</template>

<style scoped>
.message {
  margin: 0 0 1.25rem;
  overflow-wrap: anywhere;
}
</style>
