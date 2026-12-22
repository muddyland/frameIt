<script setup lang="ts">
import { Check, Copy } from '@lucide/vue';
import { computed, onMounted, ref, useTemplateRef, watch } from 'vue';

import { copyText } from '../../clipboard';
import { useToastStore } from '../../stores/toasts';
import UiButton from './UiButton.vue';

/**
 * Command output, growing line by line. It follows the end until the reader
 * scrolls up, and again once they scroll back down.
 */
const { lines, label } = defineProps<{ lines: string[]; label: string }>();

const toasts = useToastStore();
const box = useTemplateRef('box');
const root = useTemplateRef('root');
const copied = ref(false);
const text = computed(() => lines.join('\n'));

/** Fractional scroll positions and a line that is half visible still count as the end. */
const END_SLACK_PX = 24;

function toEnd() {
  const el = box.value;
  if (el) el.scrollTop = el.scrollHeight;
}

// Measured right before the new text goes in, not tracked with scroll events:
// those come a frame late, and a line arriving in between would pull the reader
// back down. Two watchers, so both halves run in the same flush.
let atEnd = true;
watch(text, () => {
  const el = box.value;
  atEnd = !el || el.scrollHeight - el.scrollTop - el.clientHeight <= END_SLACK_PX;
});
watch(
  text,
  () => {
    if (atEnd) toEnd();
  },
  { flush: 'post' },
);
onMounted(toEnd);

async function copy() {
  if (!root.value) return;
  if (!(await copyText(text.value, root.value))) {
    toasts.show('error', "Couldn't copy. Select the text and copy it by hand.");
    return;
  }
  copied.value = true;
  setTimeout(() => {
    copied.value = false;
  }, 2000);
}
</script>

<template>
  <div
    ref="root"
    class="log"
  >
    <div class="bar">
      <span class="muted">{{ label }}</span>
      <UiButton
        variant="ghost"
        :disabled="lines.length === 0"
        data-test="copy"
        @click="copy"
      >
        <component
          :is="copied ? Check : Copy"
          :size="16"
          aria-hidden="true"
        />
        {{ copied ? 'Copied' : 'Copy' }}
      </UiButton>
    </div>
    <!-- Focusable, so the keyboard can scroll it. Not a live region: a screen
         reader would read out every line of an apt upgrade. -->
    <pre
      ref="box"
      tabindex="0"
      role="log"
      aria-live="off"
      :aria-label="label"
    >{{ text }}</pre>
  </div>
</template>

<style scoped>
.log {
  position: relative;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--bg);
}

.bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0.25rem 0.25rem 0.25rem 0.75rem;
  border-bottom: 1px solid var(--border);
  font-size: 0.85rem;
}

pre {
  height: 20rem;
  max-height: 50vh;
  margin: 0;
  padding: 0.75rem;
  overflow: auto;
  font-family: ui-monospace, 'SF Mono', Menlo, Consolas, monospace;
  font-size: 0.8rem;
  line-height: 1.45;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}
</style>
