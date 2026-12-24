<script setup lang="ts">
/**
 * Adding a frame (#11), or re-enrolling one: make an enrollment token, show
 * the install command with the token in it, and keep the expiry in view.
 *
 * The token is shown exactly once — the server stores only its hash — so the
 * command and the token live in this dialog's state and nowhere else. Closing
 * the dialog forgets them; a lost token is a new token.
 */
import { computed, onBeforeUnmount, ref, useTemplateRef, watch } from 'vue';

import { agentErrorMessage } from '../api/agent';
import { copyText } from '../clipboard';
import type { CreatedEnrollmentToken } from '../api/types';
import { useEnrollmentStore } from '../stores/enrollment';
import { useToastStore } from '../stores/toasts';
import UiButton from './ui/UiButton.vue';
import UiModal from './ui/UiModal.vue';

const props = defineProps<{
  open: boolean;
  /** The frame to re-enrol; null for a brand-new frame. */
  frameId: number | null;
  frameLabel: string | null;
}>();
const emit = defineEmits<{ close: [] }>();

const enrollment = useEnrollmentStore();
const toasts = useToastStore();

const title = computed(() =>
  props.frameId === null ? 'Add a frame' : `Re-enrol ${props.frameLabel ?? 'this frame'}`,
);

const created = ref<CreatedEnrollmentToken | null>(null);
const creating = ref(false);
const error = ref('');
/** Ticks every second so the countdown moves; also drives the expiry check. */
const now = ref(Date.now());
const copied = ref('');
const commandBox = useTemplateRef('commandBox');
const tokenBox = useTemplateRef('tokenBox');

let timer: ReturnType<typeof setInterval> | null = null;

watch(
  () => props.open,
  (open) => {
    if (open) {
      created.value = null;
      error.value = '';
      copied.value = '';
      now.value = Date.now();
      if (timer === null) timer = setInterval(() => (now.value = Date.now()), 1_000);
    } else {
      // The token is shown once: closing the dialog is the choice to forget it.
      created.value = null;
      if (timer !== null) clearInterval(timer);
      timer = null;
    }
  },
);

onBeforeUnmount(() => {
  if (timer !== null) clearInterval(timer);
});

async function generate() {
  if (creating.value) return;
  creating.value = true;
  error.value = '';
  try {
    created.value = await enrollment.create(props.frameId ?? undefined);
  } catch (e) {
    error.value = agentErrorMessage(e);
  } finally {
    creating.value = false;
  }
}

/** The expiry as a countdown; null once past, which reads as "Expired". */
const remaining = computed(() => {
  if (created.value === null) return null;
  const ms = Date.parse(created.value.expires_at) - now.value;
  return ms > 0 ? ms : null;
});

const expiryText = computed(() => {
  if (remaining.value === null) return 'Expired — make a new token.';
  const total = Math.floor(remaining.value / 1_000);
  const h = Math.floor(total / 3_600);
  const m = Math.floor((total % 3_600) / 60);
  const s = total % 60;
  if (h > 0) return `Expires in ${h}h ${m}m`;
  if (m > 0) return `Expires in ${m}m ${s}s`;
  return `Expires in ${s}s`;
});

async function copy(what: 'command' | 'token') {
  if (created.value === null) return;
  const text = what === 'command' ? created.value.install_command : created.value.token;
  // The textarea fallback has to live inside the open dialog: everything
  // outside it is inert.
  const near = what === 'command' ? commandBox.value : tokenBox.value;
  if (near === null) return;
  const ok = await copyText(text, near);
  if (ok) {
    copied.value = what;
    setTimeout(() => (copied.value = ''), 2_000);
  } else {
    toasts.show('error', 'The browser blocked the clipboard. Select the text and copy it.');
  }
}
</script>

<template>
  <UiModal
    :open="open"
    :title="title"
    data-test="enrollment-dialog"
    @close="emit('close')"
  >
    <template v-if="created === null">
      <p>
        {{
          frameId === null
            ? 'Generate a token, then run the install command on the frame’s computer. The token works once and expires after 24 hours.'
            : 'Generate a token, then run the install command on this frame’s computer. The frame keeps its name and settings; only the agent is new.'
        }}
      </p>
      <p
        v-if="error"
        class="alert"
        role="alert"
        data-test="error"
      >
        {{ error }}
      </p>
      <div class="actions">
        <UiButton
          variant="ghost"
          type="button"
          @click="emit('close')"
        >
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
    <template v-else>
      <p class="muted">
        Run this on the frame’s computer. It works once.
      </p>
      <div
        ref="commandBox"
        class="secret"
      >
        <code data-test="install-command">{{ created.install_command }}</code>
        <UiButton
          variant="ghost"
          :aria-label="copied === 'command' ? 'Copied' : 'Copy the install command'"
          data-test="copy-command"
          @click="copy('command')"
        >
          {{ copied === 'command' ? 'Copied' : 'Copy' }}
        </UiButton>
      </div>
      <p class="muted token-note">
        Token — shown once, never stored in plain text:
      </p>
      <div
        ref="tokenBox"
        class="secret"
      >
        <code data-test="token">{{ created.token }}</code>
        <UiButton
          variant="ghost"
          :aria-label="copied === 'token' ? 'Copied' : 'Copy the token'"
          data-test="copy-token"
          @click="copy('token')"
        >
          {{ copied === 'token' ? 'Copied' : 'Copy' }}
        </UiButton>
      </div>
      <p
        class="expiry"
        :class="{ expired: remaining === null }"
        role="status"
        data-test="expiry"
      >
        {{ expiryText }}
      </p>
      <div class="actions">
        <UiButton
          variant="primary"
          type="button"
          data-test="done"
          @click="emit('close')"
        >
          Done
        </UiButton>
      </div>
    </template>
  </UiModal>
</template>

<style scoped>
.secret {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  margin-bottom: 0.5rem;
  padding: 0.5rem 0.75rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--bg);
}

.secret code {
  flex: 1;
  overflow-wrap: anywhere;
  font-size: 0.85rem;
}

.token-note {
  margin-top: 1rem;
}

.expiry {
  margin: 0.75rem 0 0;
  font-size: 0.9rem;
}

.expiry.expired {
  color: var(--danger);
}

.actions {
  margin-top: 1.25rem;
}
</style>