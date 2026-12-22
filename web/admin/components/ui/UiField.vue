<script setup lang="ts">
import { computed, useId } from 'vue';

/**
 * A labelled text input with an optional hint and error. Other attributes
 * (`type`, `autocomplete`, `required`, …) go to the input. For another kind of
 * control, use the default slot and give the control the slot's `id` and
 * `describedby`.
 *
 * The model is `string | number` because a `type="number"` input emits a number
 * through v-model; text-like inputs emit strings.
 */
defineOptions({ inheritAttrs: false });
const { label, hint = '', error = '' } = defineProps<{
  label: string;
  hint?: string;
  error?: string;
}>();
const model = defineModel<string | number>({ default: '' });

const id = useId();
const describedby = computed(() => (error || hint ? `${id}-note` : undefined));
</script>

<template>
  <div class="field">
    <label :for="id">{{ label }}</label>
    <slot
      :id="id"
      :describedby="describedby"
    >
      <input
        :id="id"
        v-model="model"
        v-bind="$attrs"
        class="input"
        :aria-describedby="describedby"
        :aria-invalid="error ? true : undefined"
      >
    </slot>
    <p
      v-if="describedby"
      :id="describedby"
      class="note"
      :class="{ error }"
    >
      {{ error || hint }}
    </p>
  </div>
</template>

<style scoped>
.field {
  margin-bottom: 1rem;
}

label {
  display: block;
  margin-bottom: 0.35rem;
  font-size: 0.9rem;
}

.note {
  margin: 0.35rem 0 0;
  color: var(--muted);
  font-size: 0.82rem;
}

.note.error {
  color: var(--danger);
}
</style>
