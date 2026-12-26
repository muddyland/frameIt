<script setup lang="ts">
import { computed, ref } from 'vue';

import { usePasswordForm } from '../passwordForm';
import { useSessionStore } from '../stores/session';
import { useToastStore } from '../stores/toasts';
import UiButton from './ui/UiButton.vue';
import UiField from './ui/UiField.vue';

const emit = defineEmits<{ close: [] }>();

const session = useSessionStore();
const toasts = useToastStore();
const { busy, error, wait, submit } = usePasswordForm();
const current = ref('');
const next = ref('');
const confirm = ref('');
const mismatch = computed(() => confirm.value !== '' && confirm.value !== next.value);

async function save() {
  if (mismatch.value) return;
  if (await submit(() => session.changePassword(current.value, next.value))) {
    toasts.show('success', 'Password changed. Other sessions were signed out.');
    emit('close');
  }
}
</script>

<template>
  <form @submit.prevent="save">
    <p
      v-if="error"
      class="alert"
      role="alert"
    >
      {{ error }}
    </p>
    <p
      v-if="session.user?.sso"
      class="muted"
      data-test="local-account"
    >
      This is the password of the local administrator account. Your account at the sign-in provider isn't changed.
    </p>
    <!-- For password managers: which account the new password belongs to. Not known to
         somebody from the sign-in provider. -->
    <input
      v-else
      type="text"
      class="visually-hidden"
      name="username"
      autocomplete="username"
      tabindex="-1"
      aria-hidden="true"
      readonly
      :value="session.user?.username"
    >
    <UiField
      v-model="current"
      label="Current password"
      name="current"
      type="password"
      autocomplete="current-password"
      autofocus
      required
    />
    <UiField
      v-model="next"
      label="New password"
      name="new"
      type="password"
      autocomplete="new-password"
      minlength="8"
      hint="At least 8 characters."
      required
    />
    <UiField
      v-model="confirm"
      label="Confirm new password"
      name="confirm"
      type="password"
      autocomplete="new-password"
      :error="mismatch ? 'The passwords do not match.' : ''"
      required
    />
    <div class="actions">
      <UiButton @click="emit('close')">
        Cancel
      </UiButton>
      <UiButton
        type="submit"
        variant="primary"
        :busy="busy"
        :disabled="wait > 0"
      >
        Change password
      </UiButton>
    </div>
  </form>
</template>
