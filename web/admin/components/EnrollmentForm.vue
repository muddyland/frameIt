<script setup lang="ts">
import { computed, onBeforeUnmount, ref, useTemplateRef } from 'vue';

import type { CreatedEnrollmentToken } from '../api/types';
import { copyText } from '../clipboard';
import { timeLeft } from '../format';
import { useEnrollmentStore } from '../stores/enrollment';
import { useToastStore } from '../stores/toasts';
import UiButton from './ui/UiButton.vue';
import UiField from './ui/UiField.vue';
import UiToggle from './ui/UiToggle.vue';

/**
 * Makes an enrollment token and shows the install command with it. The server
 * shows a token once and keeps only its hash, so it lives in this component
 * and nowhere else.
 */
const { frameId } = defineProps<{ frameId: number | null }>();
const emit = defineEmits<{ close: [] }>();

/**
 * The installer's own rule for `--user`. The command is pasted into a shell
 * and runs as root, so nothing else may get into it.
 */
const USER = /^[a-z_][a-z0-9_-]{0,31}$/;

const enrollment = useEnrollmentStore();
const toasts = useToastStore();

const created = ref<CreatedEnrollmentToken | null>(null);
const creating = ref(false);
const otherUser = ref(false);
const user = ref('');
const box = useTemplateRef('box');

const now = ref(Date.now());
const clock = setInterval(() => (now.value = Date.now()), 1000);
onBeforeUnmount(() => clearInterval(clock));

const left = computed(() => (created.value ? Date.parse(created.value.expires_at) - now.value : 0));
/** The page reloads the token list along with the frames. */
const used = computed(() =>
  enrollment.tokens?.some((t) => t.id === created.value?.id && t.used_at !== null),
);

const userError = computed(() =>
  otherUser.value && user.value !== '' && !USER.test(user.value)
    ? 'Lowercase letters, digits, - and _ only, not starting with a digit or -.'
    : '',
);
/** Null while another user is asked for but not (properly) named. */
const command = computed(() => {
  if (!created.value) return null;
  if (!otherUser.value) return created.value.install_command;
  return USER.test(user.value) ? `${created.value.install_command} --user ${user.value}` : null;
});

async function generate() {
  if (creating.value) return;
  creating.value = true;
  try {
    created.value = await enrollment.create(frameId);
  } catch (e) {
    toasts.failure(e);
  } finally {
    creating.value = false;
  }
}

async function copy() {
  if (!command.value || !box.value) return;
  const ok = await copyText(command.value, box.value);
  toasts.show(
    ok ? 'success' : 'error',
    ok ? 'Install command copied.' : "Couldn't copy. Select the command and copy it by hand.",
  );
}
</script>

<template>
  <template v-if="!created">
    <p v-if="frameId === null">
      This makes a one-time token and the command that installs the agent with it. The frame appears
      in the list once the command has run on its Pi.
    </p>
    <p v-else>
      For a Pi that was reinstalled or replaced. The frame keeps its name and settings. Its current
      agent, if there is one, stops working when the new one enrolls.
    </p>
    <div class="actions">
      <UiButton @click="emit('close')">
        Cancel
      </UiButton>
      <UiButton
        variant="primary"
        :busy="creating"
        data-test="generate"
        @click="generate"
      >
        Generate token
      </UiButton>
    </div>
  </template>

  <div
    v-else
    ref="box"
  >
    <p>Run this on the Pi. It is shown only now: after closing, a new token is needed.</p>
    <UiToggle
      v-model="otherUser"
      label="The Pi's user isn't “pi”"
      data-test="other-user"
    />
    <UiField
      v-if="otherUser"
      v-model="user"
      label="User name on the Pi"
      maxlength="32"
      autocomplete="off"
      autocapitalize="none"
      spellcheck="false"
      :error="userError"
      data-test="user"
    />
    <pre
      tabindex="0"
      aria-label="Install command"
      data-test="install-command"
    >{{ command ?? 'Enter the user name first.' }}</pre>
    <p
      :class="{ over: !used && left <= 0 }"
      data-test="expiry"
    >
      <template v-if="used">
        Used: the agent has enrolled.
      </template>
      <template v-else-if="left > 0">
        Works once. Expires in {{ timeLeft(left) }}.
      </template>
      <template v-else>
        This token has expired. Close this and make a new one.
      </template>
    </p>
    <div class="actions">
      <UiButton
        :disabled="!command"
        data-test="copy-command"
        @click="copy"
      >
        Copy command
      </UiButton>
      <UiButton
        variant="primary"
        data-test="done"
        @click="emit('close')"
      >
        Done
      </UiButton>
    </div>
  </div>
</template>

<style scoped>
p {
  margin: 0 0 1rem;
}

pre {
  margin: 0.5rem 0 0.75rem;
  padding: 0.75rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--bg);
  font-size: 0.85rem;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}

.over {
  color: var(--danger);
}
</style>
