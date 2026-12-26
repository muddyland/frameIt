<script setup lang="ts">
import { LoaderCircle } from '@lucide/vue';
import { RouterLink, type RouteLocationRaw } from 'vue-router';

const {
  variant = 'secondary',
  type = 'button',
  busy = false,
  disabled = false,
  to = undefined,
  href = undefined,
  sameTab = false,
} = defineProps<{
  variant?: 'primary' | 'secondary' | 'danger' | 'ghost';
  type?: 'button' | 'submit';
  /** Shows a spinner and blocks a second click. */
  busy?: boolean;
  disabled?: boolean;
  /** Makes it a link that looks like a button. */
  to?: RouteLocationRaw;
  /** The same for a page outside the admin app, in a new tab. */
  href?: string;
  /** Opens `href` in this tab instead. */
  sameTab?: boolean;
}>();
</script>

<template>
  <RouterLink
    v-if="to"
    :to="to"
    class="btn"
    :class="variant"
  >
    <slot />
  </RouterLink>
  <a
    v-else-if="href"
    :href="href"
    :target="sameTab ? undefined : '_blank'"
    rel="noopener"
    class="btn"
    :class="variant"
  >
    <slot />
  </a>
  <button
    v-else
    :type="type"
    class="btn"
    :class="variant"
    :disabled="disabled || busy"
    :aria-busy="busy || undefined"
  >
    <LoaderCircle
      v-if="busy"
      class="spin"
      :size="16"
      aria-hidden="true"
    />
    <slot />
  </button>
</template>

<style scoped>
.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 0.4rem;
  min-height: 2.25rem;
  padding: 0.4rem 0.9rem;
  border: 1px solid transparent;
  border-radius: var(--radius-s);
  font: inherit;
  font-size: 0.9rem;
  font-weight: 500;
  text-decoration: none;
  /* On the baseline, the spinner would shift a busy button against its neighbours. */
  vertical-align: middle;
  cursor: pointer;
}

.btn:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.primary {
  background: var(--accent-strong);
  color: #fff;
}

.primary:hover:not(:disabled) {
  background: var(--accent-hover);
}

.secondary {
  background: var(--surface-2);
  border-color: var(--border);
  color: var(--text);
}

.secondary:hover:not(:disabled),
.ghost:hover:not(:disabled) {
  background: var(--surface-3);
}

.danger {
  background: var(--danger-strong);
  color: #fff;
}

.danger:hover:not(:disabled) {
  background: var(--danger-hover);
}

.ghost {
  background: transparent;
  color: var(--text);
}

/* A finger needs more room than a mouse pointer. */
@media (pointer: coarse) {
  .btn {
    min-height: 2.75rem;
  }
}
</style>
