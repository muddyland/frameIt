<script setup lang="ts">
import { computed, ref } from 'vue';
import { useRouter } from 'vue-router';

import UiButton from '../components/ui/UiButton.vue';
import UiField from '../components/ui/UiField.vue';
import AuthLayout from '../layouts/AuthLayout.vue';
import { usePasswordForm } from '../passwordForm';
import { useSessionStore } from '../stores/session';

const session = useSessionStore();
const router = useRouter();
const { busy, error, wait, submit } = usePasswordForm();
const username = ref('');
const password = ref('');
const confirm = ref('');
const mismatch = computed(() => confirm.value !== '' && confirm.value !== password.value);

async function create() {
  if (mismatch.value) return;
  const ok = await submit(() => session.setup(username.value, password.value, confirm.value));
  // Also when someone else finished setup first: the guard then sends us to login.
  if (ok || !session.setupRequired) await router.replace({ name: 'dashboard' });
}
</script>

<template>
  <AuthLayout
    title="Welcome to FrameIT"
    text="Create the admin account to get started."
  >
    <form @submit.prevent="create">
      <p
        v-if="error"
        class="alert"
        role="alert"
      >
        {{ error }}
      </p>
      <UiField
        v-model="username"
        label="Username"
        name="username"
        autocomplete="username"
        autocapitalize="none"
        spellcheck="false"
        maxlength="64"
        autofocus
        required
      />
      <UiField
        v-model="password"
        label="Password"
        name="password"
        type="password"
        autocomplete="new-password"
        minlength="8"
        hint="At least 8 characters."
        required
      />
      <UiField
        v-model="confirm"
        label="Confirm password"
        name="confirm"
        type="password"
        autocomplete="new-password"
        :error="mismatch ? 'The passwords do not match.' : ''"
        required
      />
      <UiButton
        type="submit"
        variant="primary"
        :busy="busy"
        :disabled="wait > 0"
      >
        Create account
      </UiButton>
    </form>
  </AuthLayout>
</template>
