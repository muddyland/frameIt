<script setup lang="ts">
/** An on/off switch: a real checkbox, so keyboard and forms work as usual. */
const { label, disabled = false } = defineProps<{ label: string; disabled?: boolean }>();
const model = defineModel<boolean>({ default: false });
</script>

<template>
  <label
    class="toggle"
    :class="{ disabled }"
  >
    <input
      v-model="model"
      type="checkbox"
      role="switch"
      class="visually-hidden"
      :disabled="disabled"
    >
    <span
      class="track"
      aria-hidden="true"
    />
    <span>{{ label }}</span>
  </label>
</template>

<style scoped>
.toggle {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 0.6rem;
  min-height: 2rem;
  cursor: pointer;
}

.toggle.disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.track {
  position: relative;
  flex: none;
  width: 2.5rem;
  height: 1.4rem;
  border: 1px solid var(--border-strong);
  border-radius: 1rem;
  background: var(--surface-3);
  transition: background 0.15s;
}

.track::after {
  content: '';
  position: absolute;
  top: 0.15rem;
  left: 0.15rem;
  width: 1rem;
  height: 1rem;
  border-radius: 50%;
  background: var(--text);
  transition: transform 0.15s;
}

input:checked + .track {
  border-color: var(--accent-strong);
  background: var(--accent-strong);
}

input:checked + .track::after {
  transform: translateX(1.1rem);
}

input:focus-visible + .track {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
</style>
