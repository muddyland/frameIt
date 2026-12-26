<script setup lang="ts">
/**
 * The single sign-on fields of the settings form. Saving, and showing which
 * field is wrong, stay with the page: this is part of its one form.
 */
import { computed, ref, watch } from 'vue';

import { api } from '../api/client';
import type { OidcTestResult } from '../api/types';
import { copyText } from '../clipboard';
import { publicOrigin, type SettingsErrors, type SettingsForm } from '../settingsForm';
import { useToastStore } from '../stores/toasts';
import UiButton from './ui/UiButton.vue';
import UiField from './ui/UiField.vue';
import UiToggle from './ui/UiToggle.vue';

const { errors, secretSet } = defineProps<{
  errors: SettingsErrors;
  /** Whether the server has a client secret. */
  secretSet: boolean;
}>();
const form = defineModel<SettingsForm>({ required: true });

const toasts = useToastStore();
const here = window.location.origin;

const redirectUrl = computed(() => {
  const origin = publicOrigin(form.value.publicUrl);
  return origin ? `${origin}/api/auth/oidc/callback` : '';
});

const nobodyAllowed = computed(() => form.value.ssoUsers.trim() === '' && form.value.ssoGroups.trim() === '');

const secretHint = computed(() => {
  if (!secretSet) return 'Leave it empty for a public client, which uses PKCE only.';
  if (form.value.ssoSecretRemove) return 'The stored secret is removed when you save.';
  return 'A secret is stored, and is never shown. Leave this empty to keep it.';
});

const redirectRow = ref<HTMLElement | null>(null);

async function copyRedirect() {
  if (!redirectRow.value) return;
  const ok = await copyText(redirectUrl.value, redirectRow.value);
  toasts.show(ok ? 'success' : 'error', ok ? 'Redirect URL copied.' : 'Could not copy — select the field and copy manually.');
}

const testing = ref(false);
const result = ref<OidcTestResult | null>(null);

// A result is about the values it was asked with.
let asked = 0;
watch(
  () => [form.value.ssoIssuer, form.value.ssoScopes],
  () => {
    asked += 1;
    testing.value = false;
    result.value = null;
  },
);

async function test() {
  const mine = ++asked;
  testing.value = true;
  result.value = null;
  let answer: OidcTestResult;
  try {
    answer = await api.post<OidcTestResult>('/settings/oidc-test', {
      issuer: form.value.ssoIssuer.trim(),
      scopes: form.value.ssoScopes.trim(),
    });
  } catch (e) {
    answer = { ok: false, message: e instanceof Error ? e.message : String(e), warnings: [] };
  }
  if (mine !== asked) return;
  testing.value = false;
  result.value = answer;
}
</script>

<template>
  <UiToggle
    v-model="form.ssoEnabled"
    label="Let people sign in with an OpenID Connect provider"
    data-test="sso-enabled"
  />
  <p class="muted note">
    Everybody you allow below is an administrator. The password keeps working.
  </p>
  <p
    v-if="form.ssoEnabled && nobodyAllowed"
    class="alert warn"
    data-test="sso-nobody"
  >
    Nobody can sign in this way yet: add a user or a group below.
  </p>

  <h3>Provider</h3>
  <UiField
    v-model="form.ssoIssuer"
    label="Issuer URL"
    type="url"
    placeholder="https://auth.example.com"
    hint="Everything else is read from the provider's discovery document."
    autocapitalize="none"
    spellcheck="false"
    :error="errors.ssoIssuer"
    data-test="sso-issuer"
  />
  <div class="pair">
    <UiField
      v-model="form.ssoClientId"
      label="Client ID"
      autocomplete="off"
      autocapitalize="none"
      spellcheck="false"
      :error="errors.ssoClientId"
      data-test="sso-client-id"
    />
    <div>
      <UiField
        v-model="form.ssoSecret"
        label="Client secret"
        type="password"
        autocomplete="new-password"
        :hint="secretHint"
        :error="errors.ssoSecret"
        :disabled="form.ssoSecretRemove"
        data-test="sso-secret"
      />
      <UiToggle
        v-if="secretSet"
        v-model="form.ssoSecretRemove"
        class="remove"
        label="Remove the stored secret"
        data-test="sso-secret-remove"
      />
    </div>
  </div>
  <UiField
    v-model="form.ssoScopes"
    label="Scopes"
    hint="Separated by spaces. Some providers also need “groups” before they send any."
    autocapitalize="none"
    spellcheck="false"
    :error="errors.ssoScopes"
    data-test="sso-scopes"
  />
  <div class="test">
    <UiButton
      :busy="testing"
      :disabled="form.ssoIssuer.trim() === ''"
      data-test="sso-test"
      @click="test"
    >
      Test
    </UiButton>
    <div
      role="status"
      data-test="sso-test-result"
    >
      <template v-if="result">
        <p :class="result.ok ? 'ok' : 'bad'">
          {{ result.message }}
        </p>
        <p
          v-for="w in result.warnings"
          :key="w"
          class="warning"
        >
          {{ w }}
        </p>
      </template>
      <p
        v-else
        class="muted"
      >
        Reads the discovery document and the keys. It signs nobody in, and can't check the client ID or the secret.
      </p>
    </div>
  </div>

  <h3>This server</h3>
  <UiField
    v-model="form.publicUrl"
    label="Public URL"
    type="url"
    :placeholder="here"
    :hint="`Where people open FrameIT. You are on ${here} now.`"
    autocapitalize="none"
    spellcheck="false"
    :error="errors.publicUrl"
    data-test="public-url"
  />
  <UiField
    label="Redirect URL"
    hint="Enter this at the provider."
  >
    <template #default="{ id, describedby }">
      <div
        ref="redirectRow"
        class="copy"
      >
        <input
          :id="id"
          class="input"
          :value="redirectUrl"
          placeholder="Needs the public URL"
          :aria-describedby="describedby"
          readonly
          data-test="sso-redirect"
        >
        <UiButton
          :disabled="redirectUrl === ''"
          data-test="sso-redirect-copy"
          @click="copyRedirect"
        >
          Copy
        </UiButton>
      </div>
    </template>
  </UiField>
  <UiField
    v-model="form.ssoName"
    label="Display name"
    :hint="`The button says “Sign in with ${form.ssoName.trim() || 'SSO'}”.`"
    maxlength="64"
    :error="errors.ssoName"
    data-test="sso-name"
  />

  <h3>Who may sign in</h3>
  <div class="pair">
    <UiField
      label="Allowed users"
      hint="One per line: an e-mail address the provider has verified, or a subject (sub). User names don't count, because people can often change them."
      :error="errors.ssoUsers"
    >
      <template #default="{ id, describedby }">
        <textarea
          :id="id"
          v-model="form.ssoUsers"
          class="input"
          :aria-describedby="describedby"
          rows="4"
          autocapitalize="none"
          spellcheck="false"
          data-test="sso-users"
        />
      </template>
    </UiField>
    <UiField
      label="Allowed groups"
      hint="One per line, exactly as the provider sends it."
      :error="errors.ssoGroups"
    >
      <template #default="{ id, describedby }">
        <textarea
          :id="id"
          v-model="form.ssoGroups"
          class="input"
          :aria-describedby="describedby"
          rows="4"
          autocapitalize="none"
          spellcheck="false"
          data-test="sso-groups"
        />
      </template>
    </UiField>
  </div>
  <p class="muted note">
    Somebody you remove here is signed out at once. Somebody who loses access at the provider is signed out within a day.
  </p>
</template>

<style scoped>
h3 {
  margin: 1.5rem 0 0.75rem;
  font-size: 0.95rem;
}

.note {
  margin: 0.25rem 0 1rem;
  font-size: 0.85rem;
}

.pair {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(16rem, 100%), 1fr));
  gap: 0 1.25rem;
}

.remove {
  margin: -0.5rem 0 1rem;
  font-size: 0.88rem;
}

.test {
  display: flex;
  gap: 0.75rem;
  align-items: flex-start;
}

.test p {
  margin: 0.4rem 0 0;
  font-size: 0.88rem;
  overflow-wrap: anywhere;
}

.ok {
  color: var(--ok);
}

.bad {
  color: var(--danger);
}

.warning {
  color: var(--warn);
}

.copy {
  display: flex;
  gap: 0.6rem;
}
</style>
