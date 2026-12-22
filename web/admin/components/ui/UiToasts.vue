<script setup lang="ts">
import { CircleCheck, CircleX, Info, X } from '@lucide/vue';
import { nextTick, useTemplateRef, watch } from 'vue';

import { useToastStore } from '../../stores/toasts';

/** The toast stack. Mounted once, in App.vue. */
const toasts = useToastStore();
const stack = useTemplateRef('stack');
const icons = { success: CircleCheck, error: CircleX, info: Info };

/**
 * An open modal dialog sits in the browser's top layer, above any z-index. The
 * stack is a popover so it can go there too, and it is shown again for each new
 * toast because the top layer is ordered by when things were opened.
 */
watch(
  () => toasts.items.at(-1)?.id,
  async (id) => {
    await nextTick();
    const el = stack.value;
    if (!el || typeof el.showPopover !== 'function') return;
    if (el.matches(':popover-open')) el.hidePopover();
    if (id !== undefined) el.showPopover();
  },
);
</script>

<template>
  <div
    ref="stack"
    class="stack"
    popover="manual"
  >
    <div
      v-for="t in toasts.items"
      :key="t.id"
      class="toast"
      :class="t.kind"
      :role="t.kind === 'error' ? 'alert' : 'status'"
      data-test="toast"
    >
      <component
        :is="icons[t.kind]"
        class="icon"
        :size="18"
        aria-hidden="true"
      />
      <span class="text">{{ t.text }}</span>
      <button
        type="button"
        class="icon-btn"
        aria-label="Dismiss"
        @click="toasts.dismiss(t.id)"
      >
        <X
          :size="16"
          aria-hidden="true"
        />
      </button>
    </div>
  </div>
</template>

<style scoped>
.stack {
  inset: auto 1rem calc(1rem + var(--tabbar-height)) auto;
  width: min(24rem, calc(100vw - 2rem));
  margin: 0;
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  overflow: visible;
}

.toast {
  display: flex;
  align-items: center;
  gap: 0.6rem;
  margin-top: 0.5rem;
  padding: 0.6rem 0.75rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--surface-2);
  box-shadow: 0 6px 24px rgb(0 0 0 / 45%);
  font-size: 0.9rem;
}

.icon {
  flex: none;
  color: var(--accent);
}

.success .icon {
  color: var(--ok);
}

.error .icon {
  color: var(--danger);
}

.text {
  flex: 1;
  overflow-wrap: anywhere;
}
</style>
