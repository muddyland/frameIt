<script setup lang="ts">
import { X } from '@lucide/vue';
import { onMounted, useId, useTemplateRef, watch } from 'vue';

/**
 * A native modal `<dialog>`: the browser traps focus, makes the page behind it
 * inert, handles Esc and gives focus back afterwards.
 *
 * The parent owns `open`. A click on the backdrop does nothing, so a stray tap
 * can't throw away a half-filled form.
 */
const props = defineProps<{
  open: boolean;
  title: string;
  /** For content that needs the room: a log, a picker. */
  wide?: boolean;
}>();
const emit = defineEmits<{ close: [] }>();

const dialog = useTemplateRef('dialog');
const titleId = useId();

function sync() {
  const el = dialog.value;
  if (!el || el.open === props.open) return;
  if (props.open) el.showModal();
  else el.close();
}

onMounted(sync);
watch(() => props.open, sync, { flush: 'post' });

/** Browsers close a dialog on a second Esc even when `cancel` is prevented. */
function onClose() {
  if (props.open) emit('close');
}
</script>

<template>
  <dialog
    ref="dialog"
    class="modal"
    :class="{ wide }"
    :aria-labelledby="titleId"
    @cancel.prevent="emit('close')"
    @close="onClose"
  >
    <!-- Not kept while closed, so a reopened form starts empty. -->
    <template v-if="open">
      <header class="head">
        <h2 :id="titleId">
          {{ title }}
        </h2>
        <button
          type="button"
          class="icon-btn"
          aria-label="Close"
          @click="emit('close')"
        >
          <X
            :size="20"
            aria-hidden="true"
          />
        </button>
      </header>
      <slot />
    </template>
  </dialog>
</template>

<style scoped>
.modal {
  width: min(30rem, calc(100vw - 2rem));
  max-height: calc(100dvh - 2rem);
  padding: 1.25rem;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  color: var(--text);
}

.modal.wide {
  width: min(46rem, calc(100vw - 2rem));
}

.modal::backdrop {
  background: rgb(0 0 0 / 65%);
}

.head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1rem;
  margin-bottom: 1rem;
}

.head h2 {
  margin: 0;
  font-size: 1.15rem;
}
</style>
