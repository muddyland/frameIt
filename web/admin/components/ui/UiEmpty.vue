<script setup lang="ts">
/** What a list shows when it has nothing: a title, an explanation, and an action in the slot. */
const { title, text = '' } = defineProps<{ title: string; text?: string }>();
</script>

<template>
  <div class="empty">
    <p class="title">
      {{ title }}
    </p>
    <p
      v-if="text"
      class="muted"
    >
      {{ text }}
    </p>
    <slot />
  </div>
</template>

<style scoped>
.empty {
  padding: 2.5rem 1rem;
  border: 1px dashed var(--border-strong);
  border-radius: var(--radius);
  text-align: center;
}

.empty p {
  margin: 0 0 0.75rem;
}

.title {
  font-size: 1.05rem;
  font-weight: 600;
}
</style>
