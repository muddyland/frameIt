<script setup lang="ts">
import { computed, ref } from 'vue';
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

/** Why a sign-in with the provider ended here again: the codes of `sign_in_page` in oidc/mod.rs. */
const SSO_ERRORS: Record<string, string> = {
  denied: "You're not allowed to sign in here with that account.",
  expired: 'That sign-in took too long, or it was started in another browser. Try again.',
  provider: "The sign-in provider can't be reached. The password still works.",
  throttled: 'Too many attempts. Try again in a few minutes, or use the password.',
};
const ssoError = computed(() => {
  const code = route.query.error;
  if (typeof code !== 'string') return '';
  return Object.hasOwn(SSO_ERRORS, code) ? SSO_ERRORS[code] : "That sign-in didn't work. The server's log says why.";
});

const ssoUrl = computed(() => {
  if (!session.sso) return undefined;
  return `${session.sso.url}?${new URLSearchParams({ next: afterLogin(route.query.redirect) })}`;
});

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
        v-if="error || ssoError"
        class="alert"
        role="alert"
      >
        {{ error || ssoError }}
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
    <template v-if="session.sso">
      <p class="or muted">
        or
      </p>
      <UiButton
        :href="ssoUrl"
        same-tab
        class="sso"
        data-test="sso"
      >
        Sign in with {{ session.sso.name }}
      </UiButton>
    </template>
  </AuthLayout>
</template>

<style scoped>
.or {
  margin: 0.75rem 0;
  font-size: 0.85rem;
  text-align: center;
}

.sso {
  width: 100%;
  overflow-wrap: anywhere;
}
</style>
