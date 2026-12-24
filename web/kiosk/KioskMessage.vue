<script setup lang="ts">
defineProps<{ title: string }>();
</script>

<template>
  <div class="message">
    <h1>{{ title }}</h1>
    <p><slot /></p>
  </div>
</template>
