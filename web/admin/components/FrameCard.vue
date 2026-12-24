<script setup lang="ts">
import {
  Clock,
  Cpu,
  Film,
  Gauge,
  MoreVertical,
  RefreshCw,
  RotateCw,
  Settings,
  SkipForward,
  Trash2,
} from '@lucide/vue';
import { computed, onBeforeUnmount, ref, useTemplateRef, watch } from 'vue';

import { api } from '../api/client';
import type { Frame } from '../api/types';
import { timeSince } from '../format';
import { agentStatus, contentLabel, frameName, frameStatus } from '../frame';
import { useToastStore } from '../stores/toasts';
import StatusDot from './ui/StatusDot.vue';
import ThumbImage from './ThumbImage.vue';
import UiBadge from './ui/UiBadge.vue';
import UiButton from './ui/UiButton.vue';

const { frame, now, manage = false } = defineProps<{ frame: Frame; now: number; manage?: boolean }>();

/**
 * The frames page (#11) owns the dialogs: Configure and the agent panel open
 * there, Delete asks first, and Re-enrolment makes a token for this frame.
 * The dashboard keeps the plain card: Next works, Configure is a link.
 */
const emit = defineEmits<{
  configure: [Frame];
  agent: [Frame];
  remove: [Frame];
  reenroll: [Frame];
}>();

const toasts = useToastStore();
const skipping = ref(false);
const refreshing = ref(false);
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

const agentHint = computed(() => {
  if (agent.value === 'connected') return `Agent on ${name.value}`;
  if (agent.value === 'none') return `No agent is enrolled for ${name.value}`;
  return `The agent on ${name.value} is disconnected`;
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

async function refresh() {
  refreshing.value = true;
  try {
    await api.post(`/frames/${frame.id}/command`, { command: 'refresh' });
    toasts.show('success', `${name.value}: refreshing`);
  } catch (e) {
    toasts.failure(e);
  } finally {
    refreshing.value = false;
  }
}

// The one-item menu. Closes on a click outside and on Escape, as a native
// one would; the card grid has no room for a persistent row of six buttons.
const menuOpen = ref(false);
const menuRoot = useTemplateRef('menuRoot');

function onDocClick(e: Event) {
  if (menuOpen.value && !menuRoot.value?.contains(e.target as Node)) menuOpen.value = false;
}

function onDocKey(e: Event) {
  if ((e as KeyboardEvent).key === 'Escape') menuOpen.value = false;
}

watch(menuOpen, (open) => {
  if (open) {
    document.addEventListener('click', onDocClick);
    document.addEventListener('keydown', onDocKey);
  } else {
    document.removeEventListener('click', onDocClick);
    document.removeEventListener('keydown', onDocKey);
  }
});

onBeforeUnmount(() => {
  document.removeEventListener('click', onDocClick);
  document.removeEventListener('keydown', onDocKey);
});

function pickReenroll() {
  menuOpen.value = false;
  emit('reenroll', frame);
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
      <div
        class="buttons"
        :class="{ manage }"
      >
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
          <template v-if="!manage">
            Next
          </template>
        </UiButton>
        <template v-if="manage">
          <UiButton
            :busy="refreshing"
            class="icon-only"
            :title="`Refresh ${name}`"
            :aria-label="`Refresh content on ${name}`"
            @click="refresh"
          >
            <RefreshCw
              v-if="!refreshing"
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            class="icon-only"
            :title="`Configure ${name}`"
            :aria-label="`Configure ${name}`"
            @click="emit('configure', frame)"
          >
            <Settings
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            class="icon-only"
            :disabled="agent !== 'connected'"
            :title="agentHint"
            :aria-label="agentHint"
            @click="emit('agent', frame)"
          >
            <Cpu
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            variant="danger"
            class="icon-only"
            :title="`Delete ${name}`"
            :aria-label="`Delete ${name}`"
            @click="emit('remove', frame)"
          >
            <Trash2
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <div
            ref="menuRoot"
            class="menu-wrap"
          >
            <UiButton
              variant="ghost"
              class="icon-only"
              aria-haspopup="menu"
              :aria-expanded="menuOpen"
              :title="`More actions for ${name}`"
              :aria-label="`More actions for ${name}`"
              @click="menuOpen = !menuOpen"
            >
              <MoreVertical
                :size="16"
                aria-hidden="true"
              />
            </UiButton>
            <ul
              v-if="menuOpen"
              class="menu"
              role="menu"
            >
              <li>
                <button
                  type="button"
                  role="menuitem"
                  data-test="reenroll"
                  @click="pickReenroll"
                >
                  Re-enrol agent
                </button>
              </li>
            </ul>
          </div>
        </template>
        <UiButton
          v-else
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

/* The manage row is icons: six of them do not fit as words, and the title
   and aria-label carry what the word would have. */
.buttons.manage {
  flex-wrap: wrap;
}

.buttons.manage > * {
  flex: none;
}

.icon-only {
  min-width: 2.25rem;
  padding: 0.4rem;
}

.menu-wrap {
  position: relative;
}

.menu {
  position: absolute;
  top: calc(100% + 0.25rem);
  right: 0;
  z-index: 5;
  min-width: 10rem;
  margin: 0;
  padding: 0.25rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--surface);
  box-shadow: 0 4px 12px rgb(0 0 0 / 25%);
  list-style: none;
}

.menu button {
  width: 100%;
  padding: 0.4rem 0.6rem;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: var(--text);
  font: inherit;
  font-size: 0.9rem;
  text-align: left;
  cursor: pointer;
}

.menu button:hover {
  background: var(--surface-3);
}
</style>