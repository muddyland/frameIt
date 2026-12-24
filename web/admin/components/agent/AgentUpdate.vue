<script setup lang="ts">
import { Download } from '@lucide/vue';
import { computed, ref, watch } from 'vue';

import type { AgentSession } from '../../agentSession';
import { agentTimedOut } from '../../api/agent';
import { api } from '../../api/client';
import type { Frame, MessageResult, ReleaseManifest } from '../../api/types';
import { sleep } from '../../sleep';
import { useFramesStore } from '../../stores/frames';
import UiButton from '../ui/UiButton.vue';

/**
 * Updates the agent to the build this server carries. The agent downloads it,
 * answers, exits, and comes back as the new version, so the end of an update
 * is a reconnect and not an answer.
 */
const { session, frame } = defineProps<{ session: AgentSession; frame: Frame }>();

/** How long the new version may take to connect before the panel says so. */
const WAIT_MS = 60_000;
const CHECK_MS = 3_000;
const REQUEST_TIMEOUT_MS = 15_000;

const frames = useFramesStore();

/** `late`: not back within [`WAIT_MS`]. That isn't a failure, it may still come. */
const state = ref<'idle' | 'sending' | 'waiting' | 'late' | 'done'>('idle');
/** What the server offers; null while unknown. */
const offered = ref<string | null>(null);
/** What it came back as. Kept here, because the polled `frame` is behind for a moment. */
const updatedTo = ref('');

api
  .get<ReleaseManifest>('/agents/releases/manifest', {
    signal: session.signal,
    timeoutMs: REQUEST_TIMEOUT_MS,
  })
  .then(
    (m) => (offered.value = m.version),
    () => {}, // Only the "→ y" is missing without it.
  );

const available = computed(() => frame.agent?.update_available === true);
const busy = computed(() => state.value === 'sending' || state.value === 'waiting');

/** The server compares the versions, so this holds even if it was updated in the meantime. */
const isUpdated = (f: Frame) => f.agent?.connected === true && !f.agent.update_available;

function finish(f: Frame) {
  updatedTo.value = f.agent?.version ?? '';
  state.value = 'done';
  session.returned();
}

async function update() {
  if (busy.value) return;
  state.value = 'sending';
  try {
    // Without params the server fills in its build for this agent.
    await session.act<MessageResult>('agent.update');
  } catch (e) {
    // No answer in time is a slow download, which goes on.
    if (!agentTimedOut(e)) {
      state.value = 'idle';
      session.failed(e);
      return;
    }
  }
  state.value = 'waiting';
  await waitForReconnect();
}

async function waitForReconnect() {
  const { signal } = session;
  const deadline = Date.now() + WAIT_MS;
  while (!signal.aborted) {
    // A failed check is no verdict on the update: the next one may work.
    const now = await api
      .get<Frame>(`/frames/${session.frameId}`, { signal, timeoutMs: REQUEST_TIMEOUT_MS })
      .catch(() => null);
    if (signal.aborted) return;
    if (now && isUpdated(now)) {
      finish(now);
      void frames.refresh();
      return;
    }
    if (Date.now() >= deadline) {
      state.value = 'late';
      return;
    }
    await sleep(CHECK_MS, signal);
  }
}

// After that the polled list is what notices.
watch(
  () => frame,
  (f) => {
    if (state.value === 'late' && isUpdated(f)) finish(f);
  },
);
</script>

<template>
  <section
    v-if="available || state !== 'idle'"
    class="update"
    data-test="update"
  >
    <p
      role="status"
      data-test="update-text"
    >
      <template v-if="state === 'done'">
        Updated to {{ updatedTo }}.
      </template>
      <template v-else-if="state === 'sending'">
        The agent is downloading the update…
      </template>
      <template v-else-if="state === 'waiting'">
        Waiting for the agent to come back with the new version…
      </template>
      <template v-else-if="state === 'late'">
        The agent hasn't come back with the new version after 60 seconds. It may still be
        updating. If it stays away, look at its log on the Pi.
      </template>
      <template v-else>
        Update available: {{ frame.agent?.version }} → {{ offered ?? 'the version on this server' }}
      </template>
    </p>
    <UiButton
      v-if="state !== 'done'"
      variant="primary"
      :busy="busy"
      data-test="update-agent"
      @click="update"
    >
      <Download
        v-if="!busy"
        :size="16"
        aria-hidden="true"
      />
      {{ state === 'late' ? 'Try again' : 'Update agent' }}
    </UiButton>
  </section>
</template>

<style scoped>
.update {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 0.6rem 1rem;
  padding: 0.75rem 1rem;
  border: 1px solid var(--accent);
  border-radius: var(--radius-s);
}

p {
  flex: 1 1 16rem;
  margin: 0;
  overflow-wrap: anywhere;
}
</style>
