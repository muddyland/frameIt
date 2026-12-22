<script setup lang="ts">
const { tone = 'neutral' } = defineProps<{
  tone?: 'neutral' | 'ok' | 'warn' | 'danger' | 'accent';
}>();
</script>

<template>
  <span
    class="badge"
    :class="tone"
  ><slot /></span>
</template>

<style scoped>
.badge {
  display: inline-block;
  padding: 0.1rem 0.5rem;
  border: 1px solid currentcolor;
  border-radius: 1rem;
  font-size: 0.75rem;
  font-weight: 500;
  white-space: nowrap;
}

.neutral {
  color: var(--muted);
}

.ok {
  color: var(--ok);
}

.warn {
  color: var(--warn);
}

.danger {
  color: var(--danger);
}

.accent {
  color: var(--accent);
}
</style>
