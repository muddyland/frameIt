<script setup lang="ts">
import { ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';

import { afterLogin } from '../afterLogin';
import UiButton from '../components/ui/UiButton.vue';
import UiField from '../components/ui/UiField.vue';
import AuthLayout from '../layouts/AuthLayout.vue';
import { usePasswordForm } from '../passwordForm';
import { useSessionStore } from '../stores/session';

const session = useSessionStore();
const route = useRoute();
const router = useRouter();
const { busy, error, wait, submit } = usePasswordForm();
const username = ref('');
const password = ref('');

async function signIn() {
  if (await submit(() => session.login(username.value, password.value))) {
    await router.replace(afterLogin(route.query.redirect));
  } else {
    password.value = '';
  }
}
</script>

<template>
  <AuthLayout title="FrameIT">
    <form @submit.prevent="signIn">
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
        autofocus
        required
      />
      <UiField
        v-model="password"
        label="Password"
        name="password"
        type="password"
        autocomplete="current-password"
        required
      />
      <UiButton
        type="submit"
        variant="primary"
        :busy="busy"
        :disabled="wait > 0"
      >
        Sign in
      </UiButton>
    </form>
  </AuthLayout>
</template>
