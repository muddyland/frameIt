<script setup lang="ts">
import { Clock, Film, Gauge, RotateCw, Settings, SkipForward } from '@lucide/vue';
import { computed, ref } from 'vue';

import { api } from '../api/client';
import type { Frame } from '../api/types';
import { timeSince } from '../format';
import { agentStatus, contentLabel, frameName, frameStatus } from '../frame';
import { useToastStore } from '../stores/toasts';
import StatusDot from './ui/StatusDot.vue';
import ThumbImage from './ThumbImage.vue';
import UiBadge from './ui/UiBadge.vue';
import UiButton from './ui/UiButton.vue';

const { frame, now } = defineProps<{ frame: Frame; now: number }>();

const toasts = useToastStore();
const skipping = ref(false);
const status = computed(() => frameStatus(frame, now));
const agent = computed(() => agentStatus(frame));
const name = computed(() => frameName(frame));

const FRAME_DOT = { online: 'ok', offline: 'danger', never: 'idle' } as const;
const FRAME_TEXT = { online: 'Online', offline: 'Offline', never: 'Never seen' };
const AGENT_DOT = { connected: 'ok', disconnected: 'danger', none: 'idle' } as const;

const agentText = computed(() => {
  if (agent.value === 'connected') return 'Agent connected';
  if (agent.value === 'none') return 'No agent';
  return `Agent disconnected, last seen ${timeSince(frame.agent?.last_seen ?? null, now)}`;
});

async function skip() {
  skipping.value = true;
  try {
    await api.post(`/frames/${frame.id}/command`, { command: 'next' });
    toasts.show('success', `${name.value}: showing the next item`);
  } catch (e) {
    toasts.failure(e);
  } finally {
    skipping.value = false;
  }
}
</script>

<template>
  <article
    class="frame"
    :class="{ down: status === 'offline' }"
    data-test="frame-card"
  >
    <div class="preview">
      <ThumbImage
        :key="frame.preview?.thumb_url ?? ''"
        :src="frame.preview?.thumb_url"
      >
        <Film
          class="muted"
          :size="32"
          aria-hidden="true"
        />
      </ThumbImage>
      <p
        class="caption"
        data-test="content"
      >
        <template v-if="frame.preview">
          <UiBadge>{{ contentLabel(frame.preview.type) }}</UiBadge>
          <span class="title">{{ frame.preview.title || 'Untitled' }}</span>
        </template>
        <span
          v-else
          class="muted"
        >Nothing shown yet</span>
      </p>
    </div>
    <div class="body">
      <header>
        <h2 :title="name">
          {{ name }}
        </h2>
        <StatusDot
          :status="FRAME_DOT[status]"
          data-test="frame-status"
        >
          {{ FRAME_TEXT[status] }}
        </StatusDot>
      </header>
      <ul class="facts muted">
        <li>
          <Clock
            :size="14"
            aria-hidden="true"
          />
          Seen {{ timeSince(frame.last_seen, now) }}
        </li>
        <li>
          <RotateCw
            :size="14"
            aria-hidden="true"
          />
          {{ frame.rotation }}°
        </li>
        <li>
          <Film
            :size="14"
            aria-hidden="true"
          />
          {{ frame.content_mode === 'pinned' ? 'Pinned' : 'Pool' }}
        </li>
        <li>
          <Gauge
            :size="14"
            aria-hidden="true"
          />
          {{ frame.interval_seconds }}s
        </li>
      </ul>
      <div class="agent">
        <StatusDot
          class="agent-status"
          :status="AGENT_DOT[agent]"
          data-test="agent-status"
        >
          {{ agentText }}
        </StatusDot>
        <span
          v-if="frame.agent?.version"
          class="version muted"
        >{{ frame.agent.version }}</span>
        <UiBadge
          v-if="agent !== 'none' && frame.agent?.update_available"
          tone="warn"
        >
          Update
        </UiBadge>
      </div>
      <div class="buttons">
        <UiButton
          :busy="skipping"
          :aria-label="`Next item on ${name}`"
          @click="skip"
        >
          <SkipForward
            v-if="!skipping"
            :size="16"
            aria-hidden="true"
          />
          Next
        </UiButton>
        <UiButton
          :to="{ name: 'frames' }"
          :aria-label="`Configure ${name}`"
        >
          <Settings
            :size="16"
            aria-hidden="true"
          />
          Configure
        </UiButton>
      </div>
    </div>
  </article>
</template>

<style scoped>
.frame {
  display: flex;
  flex-direction: column;
  min-width: 0;
  overflow: hidden;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
}

.frame.down {
  border-color: var(--danger);
}

.preview {
  position: relative;
  display: grid;
  place-items: center;
  height: 10rem;
  background: var(--bg);
}

.preview img {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.caption {
  position: absolute;
  inset: auto 0 0;
  display: flex;
  align-items: center;
  gap: 0.5rem;
  margin: 0;
  padding: 0.4rem 0.75rem;
  background: rgb(0 0 0 / 72%);
  font-size: 0.85rem;
}

.title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.body {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 0.75rem;
  padding: 1rem;
}

header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
}

h2 {
  min-width: 0;
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.facts {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1rem;
  margin: 0;
  padding: 0;
  font-size: 0.85rem;
  list-style: none;
}

.facts li {
  display: inline-flex;
  align-items: center;
  gap: 0.3rem;
}

.agent {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.75rem;
  /* With or without the Update badge, so the rows line up across cards. */
  min-height: 2.5rem;
  margin-top: auto;
  padding-top: 0.75rem;
  border-top: 1px solid var(--border);
  font-size: 0.85rem;
}

.agent-status {
  white-space: normal;
}

.version {
  overflow-wrap: anywhere;
}

.buttons {
  display: flex;
  gap: 0.5rem;
}

.buttons > * {
  flex: 1;
}
</style>
