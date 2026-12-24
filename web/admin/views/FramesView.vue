<script setup lang="ts">
import { Download, Plus, RotateCw } from '@lucide/vue';
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';

import { agentCall, agentErrorMessage, agentTimedOut } from '../api/agent';
import type { EnrollmentToken, Frame, MessageResult } from '../api/types';
import AgentPanel from '../components/AgentPanel.vue';
import ConfigureFrameDialog from '../components/ConfigureFrameDialog.vue';
import EnrollmentDialog from '../components/EnrollmentDialog.vue';
import FrameCard from '../components/FrameCard.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiEmpty from '../components/ui/UiEmpty.vue';
import { timeLeft, timeSince } from '../format';
import { frameName } from '../frame';
import { useConfirmStore } from '../stores/confirm';
import { useEnrollmentStore } from '../stores/enrollment';
import { useFramesStore } from '../stores/frames';
import { useToastStore } from '../stores/toasts';

/**
 * The frames page (#11). The legacy "Remove unregistered" is missing on
 * purpose: it deleted every frame without an agent, which in v2 includes the
 * imported ones whose Pi hasn't had the new installer yet.
 */
const store = useFramesStore();
const enrollment = useEnrollmentStore();
const confirm = useConfirmStore();
const toasts = useToastStore();

const now = computed(() => store.updatedAt ?? Date.now());

onMounted(() => {
  store.start();
  void enrollment.load();
});
onUnmounted(store.stop);
// A frame that has just enrolled used up a token.
watch(
  () => store.updatedAt,
  () => void enrollment.load(),
);

const refreshing = ref(false);
async function refresh() {
  refreshing.value = true;
  await Promise.all([store.refresh(), enrollment.load()]);
  refreshing.value = false;
}

// ── Dialogs ─────────────────────────────────────────────────────────────────

/** By id, so an open dialog follows the polled list, and closes when its frame is gone. */
const open = ref<{ dialog: 'configure' | 'agent' | 'enroll'; id: number | null } | null>(null);

function frameFor(dialog: 'configure' | 'agent' | 'enroll'): Frame | null {
  const o = open.value;
  return (o?.dialog === dialog && store.frames?.find((f) => f.id === o.id)) || null;
}

const enrollOpen = computed(
  () => open.value?.dialog === 'enroll' && (open.value.id === null || frameFor('enroll') !== null),
);

function show(dialog: 'configure' | 'agent' | 'enroll', frame: Frame | null) {
  open.value = { dialog, id: frame?.id ?? null };
}

function close() {
  open.value = null;
}

// ── Actions ─────────────────────────────────────────────────────────────────

async function remove(frame: Frame) {
  const name = frameName(frame);
  const ok = await confirm.ask({
    title: `Delete ${name}?`,
    message:
      'Its settings, history and tokens are deleted. The agent stays installed on the Pi but can no longer connect.',
    action: 'Delete',
    danger: true,
  });
  if (!ok) return;
  try {
    await store.deleteFrame(frame.id);
    toasts.show('success', `${name} deleted`);
    void enrollment.load();
  } catch (e) {
    toasts.failure(e);
  }
}

const plural = (n: number) => `${n} frame${n === 1 ? '' : 's'}`;

const applying = ref(false);
async function applyDefaults() {
  const ok = await confirm.ask({
    title: 'Apply the defaults to every frame?',
    message:
      'Interval, rotation, content mode and pinned item of every frame are replaced with the defaults from Settings. Names stay.',
    action: 'Apply to all',
    danger: true,
  });
  if (!ok) return;
  applying.value = true;
  try {
    toasts.show('success', `Defaults applied to ${plural(await store.applyDefaults())}`);
  } catch (e) {
    toasts.failure(e);
  } finally {
    applying.value = false;
  }
}

const updatable = computed(
  () => store.frames?.filter((f) => f.agent?.connected && f.agent.update_available) ?? [],
);
const updatingAll = ref(false);

async function updateAll() {
  const targets = updatable.value;
  const ok = await confirm.ask({
    title: `Update the agent on ${plural(targets.length)}?`,
    message: 'Each agent downloads the new version, restarts and reconnects by itself.',
    action: 'Update all',
  });
  if (!ok) return;
  updatingAll.value = true;
  const failed: string[] = [];
  await Promise.all(
    targets.map(async (f) => {
      try {
        await agentCall<MessageResult>(f.id, 'agent.update');
      } catch (e) {
        // A timeout is a slow download, not a failure.
        if (!agentTimedOut(e)) failed.push(`${frameName(f)}: ${agentErrorMessage(e)}`);
      }
    }),
  );
  updatingAll.value = false;
  if (failed.length < targets.length) {
    toasts.show('success', `Update sent to ${plural(targets.length - failed.length)}`);
  }
  for (const text of failed) toasts.show('error', text);
}

// ── Tokens ──────────────────────────────────────────────────────────────────

const unused = computed(() => enrollment.tokens?.filter((t) => t.used_at === null) ?? []);
const used = computed(() => enrollment.tokens?.filter((t) => t.used_at !== null) ?? []);

function tokenFrame(t: EnrollmentToken): string {
  if (t.frame_id === null) return 'New frame';
  const frame = store.frames?.find((f) => f.id === t.frame_id);
  return frame ? frameName(frame) : `Frame ${t.frame_id}`;
}

function expiry(t: EnrollmentToken): string {
  const left = Date.parse(t.expires_at) - now.value;
  return left > 0 ? `expires in ${timeLeft(left)}` : 'expired';
}

async function revoke(t: EnrollmentToken) {
  try {
    await enrollment.revoke(t.id);
    toasts.show('success', 'Token revoked');
  } catch (e) {
    toasts.failure(e);
    // It may have been used in the meantime.
    void enrollment.load();
  }
}
</script>

<template>
  <header class="head">
    <h1>Frames</h1>
    <div class="actions">
      <UiButton
        :busy="refreshing"
        @click="refresh"
      >
        <RotateCw
          v-if="!refreshing"
          :size="16"
          aria-hidden="true"
        />
        Refresh
      </UiButton>
      <UiButton
        v-if="store.frames?.length"
        :busy="applying"
        data-test="apply-defaults"
        @click="applyDefaults"
      >
        Apply defaults to all
      </UiButton>
      <UiButton
        v-if="updatable.length || updatingAll"
        :busy="updatingAll"
        data-test="update-all"
        @click="updateAll"
      >
        <Download
          v-if="!updatingAll"
          :size="16"
          aria-hidden="true"
        />
        Update all ({{ updatable.length }})
      </UiButton>
      <UiButton
        variant="primary"
        data-test="add-frame"
        @click="show('enroll', null)"
      >
        <Plus
          :size="16"
          aria-hidden="true"
        />
        Add frame
      </UiButton>
    </div>
  </header>

  <p
    v-if="store.error"
    class="alert warn"
    role="alert"
  >
    Couldn't refresh: {{ store.error }}.
    <template v-if="store.updatedAt">
      Showing what was there at {{ new Date(store.updatedAt).toLocaleTimeString() }}.
    </template>
  </p>

  <p
    v-if="!store.frames && !store.error"
    class="muted"
  >
    Loading…
  </p>
  <UiEmpty
    v-else-if="store.frames?.length === 0"
    title="No frames yet"
    text="Add one: you get a command to run on its Pi."
  />
  <div
    v-else-if="store.frames"
    class="frames"
  >
    <FrameCard
      v-for="f in store.frames"
      :key="f.id"
      :frame="f"
      :now="now"
      manage
      @configure="show('configure', $event)"
      @agent="show('agent', $event)"
      @reenroll="show('enroll', $event)"
      @remove="remove"
    />
  </div>

  <section
    class="tokens"
    data-test="tokens"
  >
    <h2>Enrollment tokens</h2>
    <p
      v-if="enrollment.error"
      class="alert warn"
      role="alert"
    >
      Couldn't load the tokens: {{ enrollment.error }}
    </p>
    <p
      v-if="enrollment.tokens && unused.length === 0"
      class="muted"
    >
      No unused tokens.
    </p>
    <ul>
      <li
        v-for="t in unused"
        :key="t.id"
        data-test="unused-token"
      >
        <span>#{{ t.id }} · {{ tokenFrame(t) }} · <span class="muted">{{ expiry(t) }}</span></span>
        <UiButton
          :aria-label="`Revoke token ${t.id}`"
          @click="revoke(t)"
        >
          Revoke
        </UiButton>
      </li>
    </ul>
    <details v-if="used.length">
      <summary>Used ({{ used.length }})</summary>
      <ul>
        <li
          v-for="t in used"
          :key="t.id"
          data-test="used-token"
        >
          <span>#{{ t.id }} · {{ tokenFrame(t) }} · <span class="muted">used {{ timeSince(t.used_at, now) }}</span></span>
        </li>
      </ul>
    </details>
  </section>

  <ConfigureFrameDialog
    :frame="frameFor('configure')"
    @close="close"
  />
  <AgentPanel
    :frame="frameFor('agent')"
    @close="close"
  />
  <EnrollmentDialog
    :open="enrollOpen"
    :frame="frameFor('enroll')"
    @close="close"
  />
</template>

<style scoped>
.head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem 1rem;
  margin-bottom: 1.25rem;
}

.frames {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(19rem, 100%), 1fr));
  gap: 1rem;
}

.tokens {
  margin-top: 2rem;
}

ul {
  margin: 0;
  padding: 0;
  list-style: none;
}

li {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  padding: 0.4rem 0;
  border-bottom: 1px solid var(--border);
  font-size: 0.9rem;
  overflow-wrap: anywhere;
}

details {
  margin-top: 0.75rem;
}

summary {
  cursor: pointer;
}
</style>
