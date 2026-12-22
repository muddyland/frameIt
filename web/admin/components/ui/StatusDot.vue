<script setup lang="ts">
/** A coloured dot with its meaning in words next to it: colour alone doesn't reach everyone. */
defineProps<{ status: 'ok' | 'danger' | 'warn' | 'idle' }>();
</script>

<template>
  <span class="status">
    <span
      class="dot"
      :class="status"
      aria-hidden="true"
    />
    <slot />
  </span>
</template>

<style scoped>
.status {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  white-space: nowrap;
}

.dot {
  flex: none;
  width: 0.6rem;
  height: 0.6rem;
  border-radius: 50%;
}

.ok {
  background: var(--ok);
}

.danger {
  background: var(--danger);
}

.warn {
  background: var(--warn);
}

/* Hollow, so "never" differs from "offline" by shape too. */
.idle {
  border: 2px solid var(--muted);
}
</style>
