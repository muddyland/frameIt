<script setup lang="ts">
/**
 * The frames page (#11): the fleet, and everything done to one frame.
 *
 * Each card carries the legacy page's actions — configure, the agent panel,
 * next, refresh, delete, and re-enrolment through its token — plus the two
 * fleet-wide ones the page keeps: "Add a frame" (an enrollment token) and
 * "Update all" (the agent update to every connected frame that offers one).
 * "Remove stale frames" is deliberately absent: the server has no endpoint
 * for it, and v2 frames imported without an agent would be deleted by the
 * legacy rule. Muddy decides whether it comes back.
 */
import { RefreshCw } from '@lucide/vue';
import { computed, onMounted, onUnmounted, ref } from 'vue';

import { agentCall, agentErrorMessage } from '../api/agent';
import type { EnrollmentToken, Frame, MessageResult } from '../api/types';
import AgentPanel from '../components/AgentPanel.vue';
import ConfigureFrameDialog from '../components/ConfigureFrameDialog.vue';
import EnrollmentDialog from '../components/EnrollmentDialog.vue';
import FrameCard from '../components/FrameCard.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiEmpty from '../components/ui/UiEmpty.vue';
import { frameName } from '../frame';
import { useConfirmStore } from '../stores/confirm';
import { useEnrollmentStore } from '../stores/enrollment';
import { useFramesStore } from '../stores/frames';
import { useToastStore } from '../stores/toasts';

const store = useFramesStore();
const enrollment = useEnrollmentStore();
const confirm = useConfirmStore();
const toasts = useToastStore();

const now = computed(() => store.updatedAt ?? Date.now());
const refreshing = ref(false);

onMounted(() => {
  store.start();
  void enrollment.load();
});
onUnmounted(store.stop);

async function refresh() {
  refreshing.value = true;
  await store.refresh();
  refreshing.value = false;
}

// ── Dialogs ─────────────────────────────────────────────────────────────────
// They work off ids, so a store refresh swaps the frame under an open dialog
// without freezing a stale copy.

const configureId = ref<number | null>(null);
const agentId = ref<number | null>(null);
const reenrollId = ref<number | null>(null);
const adding = ref(false);

function liveFrame(id: number | null): Frame | null {
  if (id === null) return null;
  return store.frames?.find((f) => f.id === id) ?? null;
}

const configureFrame = computed(() => liveFrame(configureId.value));
const agentFrame = computed(() => liveFrame(agentId.value));
const reenrollFrame = computed(() => liveFrame(reenrollId.value));

function onConfigure(frame: Frame) {
  configureId.value = frame.id;
}

function onAgent(frame: Frame) {
  agentId.value = frame.id;
}

function onReenroll(frame: Frame) {
  reenrollId.value = frame.id;
}

function closeEnrollment() {
  adding.value = false;
  reenrollId.value = null;
}

async function onRemove(frame: Frame) {
  const ok = await confirm.ask({
    title: `Delete ${frameName(frame)}`,
    message:
      'The frame, its history and its enrollment tokens are removed. The agent on the frame keeps running until it is told otherwise.',
    action: 'Delete',
    danger: true,
  });
  if (!ok) return;
  try {
    await store.deleteFrame(frame.id);
    toasts.show('success', `${frameName(frame)}: deleted`);
  } catch (e) {
    toasts.failure(e);
  }
}

/** The agent panel refreshes the list once its update lands, so the card agrees. */
function onAgentUpdated() {
  void store.refresh();
}

// ── Update all ──────────────────────────────────────────────────────────────

const updatingAll = ref(false);

const updatable = computed(
  () =>
    store.frames?.filter((f) => f.agent?.connected && f.agent.update_available).length ?? 0,
);

async function updateAll() {
  if (updatingAll.value) return;
  const targets = (store.frames ?? []).filter(
    (f) => f.agent?.connected && f.agent.update_available,
  );
  if (targets.length === 0) return;
  updatingAll.value = true;
  let started = 0;
  const failed: string[] = [];
  // One at a time: the agent runs one apt-style job at a time, and a frame
  // that answers "busy" should not take the next one with it.
  for (const frame of targets) {
    try {
      await agentCall<MessageResult>(frame.id, 'agent.update');
      started += 1;
    } catch (e) {
      failed.push(`${frameName(frame)}: ${agentErrorMessage(e)}`);
    }
  }
  updatingAll.value = false;
  if (started > 0) {
    toasts.show(
      'success',
      `Update started on ${started} frame${started === 1 ? '' : 's'}. Each reconnects with the new version on its own.`,
    );
  }
  if (failed.length > 0) toasts.show('error', failed.join(' · '));
}

// ── Tokens ──────────────────────────────────────────────────────────────────

const pendingTokens = computed(
  () => (enrollment.tokens ?? []).filter((t) => t.used_at === null),
);

const usedTokens = computed(
  () => (enrollment.tokens ?? []).filter((t) => t.used_at !== null),
);

function expiryLabel(token: EnrollmentToken): string {
  if (token.used_at !== null) return 'Used';
  const ms = Date.parse(token.expires_at) - now.value;
  if (ms <= 0) return 'Expired';
  const hours = Math.floor(ms / 3_600_000);
  if (hours >= 1) return `Expires in ${hours}h`;
  return `Expires in ${Math.max(1, Math.floor(ms / 60_000))}m`;
}

async function revoke(token: EnrollmentToken) {
  try {
    await enrollment.revoke(token.id);
    toasts.show('success', 'Token revoked.');
  } catch (e) {
    toasts.failure(e);
  }
}
</script>

<template>
  <div>
    <header class="head">
      <div>
        <h1>Frames</h1>
        <p class="muted">
          Every screen, its agent, and the tokens that enrol them.
        </p>
      </div>
      <div class="head-actions">
        <UiButton
          variant="ghost"
          :busy="refreshing"
          aria-label="Refresh the list"
          @click="refresh"
        >
          <RefreshCw
            :size="16"
            aria-hidden="true"
          />
          Refresh
        </UiButton>
        <UiButton
          v-if="updatable > 0"
          :busy="updatingAll"
          data-test="update-all"
          @click="updateAll"
        >
          Update all ({{ updatable }})
        </UiButton>
        <UiButton
          variant="primary"
          data-test="add-frame"
          @click="adding = true"
        >
          Add a frame
        </UiButton>
      </div>
    </header>

    <p
      v-if="store.error"
      class="alert"
      role="alert"
    >
      {{ store.error }}
    </p>

    <UiEmpty
      v-if="store.frames !== null && store.frames.length === 0"
      title="No frames yet"
      text="Generate an enrollment token and run the install command on the frame's computer."
    >
      <UiButton
        variant="primary"
        @click="adding = true"
      >
        Add a frame
      </UiButton>
    </UiEmpty>

    <div
      v-else-if="store.frames !== null"
      class="grid"
      data-test="frames"
    >
      <FrameCard
        v-for="frame in store.frames"
        :key="frame.id"
        :frame="frame"
        :now="now"
        manage
        @configure="onConfigure"
        @agent="onAgent"
        @remove="onRemove"
        @reenroll="onReenroll"
      />
    </div>

    <section
      class="tokens"
      data-test="tokens"
    >
      <h2>Enrollment tokens</h2>
      <p
        v-if="enrollment.error"
        class="alert"
        role="alert"
      >
        {{ enrollment.error }}
      </p>
      <p
        v-else-if="pendingTokens.length === 0 && usedTokens.length === 0"
        class="muted"
      >
        No tokens yet.
      </p>
      <ul
        v-else
        class="token-list"
      >
        <li
          v-for="token in pendingTokens"
          :key="token.id"
        >
          <span>
            #{{ token.id }}
            <span
              class="muted"
              :class="{ expired: expiryLabel(token) === 'Expired' }"
            >{{ expiryLabel(token) }}</span>
          </span>
          <UiButton
            variant="ghost"
            :aria-label="`Revoke token ${token.id}`"
            data-test="revoke"
            @click="revoke(token)"
          >
            Revoke
          </UiButton>
        </li>
        <li
          v-for="token in usedTokens"
          :key="token.id"
        >
          <span class="muted">
            #{{ token.id }} · used
            <template v-if="token.frame_id !== null">· frame #{{ token.frame_id }}</template>
          </span>
        </li>
      </ul>
    </section>

    <ConfigureFrameDialog
      :open="configureFrame !== null"
      :frame="configureFrame"
      @close="configureId = null"
    />
    <AgentPanel
      :open="agentFrame !== null"
      :frame="agentFrame"
      @close="agentId = null"
      @updated="onAgentUpdated"
    />
    <EnrollmentDialog
      :open="adding || reenrollFrame !== null"
      :frame-id="reenrollFrame?.id ?? null"
      :frame-label="reenrollFrame ? frameName(reenrollFrame) : null"
      @close="closeEnrollment"
    />
  </div>
</template>

<style scoped>
.head {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  justify-content: space-between;
  gap: 0.75rem;
  margin-bottom: 1rem;
}

h1 {
  margin: 0;
}

.head p {
  margin: 0.25rem 0 0;
}

.head-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(17rem, 1fr));
  gap: 1rem;
}

.tokens {
  margin-top: 2rem;
  padding-top: 1rem;
  border-top: 1px solid var(--border);
}

h2 {
  margin: 0 0 0.6rem;
  font-size: 1.1rem;
}

.token-list {
  margin: 0;
  padding: 0;
  list-style: none;
}

.token-list li {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  padding: 0.35rem 0;
  border-bottom: 1px solid var(--border);
  font-size: 0.9rem;
}

.token-list li:last-child {
  border-bottom: 0;
}

.token-list .muted {
  display: inline-flex;
  gap: 0.5rem;
}

.expired {
  color: var(--danger);
}
</style>