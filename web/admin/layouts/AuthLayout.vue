<script setup lang="ts">
/** The centred card that login and setup share. */
defineProps<{ title: string; text?: string }>();
</script>

<template>
  <main class="auth">
    <section class="box">
      <img
        src="../assets/icon.svg"
        alt=""
        width="80"
        height="64"
      >
      <h1>{{ title }}</h1>
      <p
        v-if="text"
        class="muted"
      >
        {{ text }}
      </p>
      <slot />
    </section>
  </main>
</template>

<style scoped>
.auth {
  display: grid;
  place-items: center;
  min-height: 100dvh;
  padding: 1rem;
}

.box {
  width: min(24rem, 100%);
  padding: 1.75rem 1.5rem;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
}

img {
  display: block;
  margin: 0 auto 0.75rem;
}

h1 {
  text-align: center;
}

.box > p {
  margin: 0.25rem 0 0;
  text-align: center;
}

.box :deep(form) {
  margin-top: 1.5rem;
}

.box :deep(button[type='submit']) {
  width: 100%;
}
</style>
