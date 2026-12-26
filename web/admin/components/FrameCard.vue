<script setup lang="ts">
import {
  Clock,
  Cpu,
  Eye,
  Film,
  Gauge,
  MoreVertical,
  RefreshCw,
  RotateCw,
  Settings,
  SkipForward,
  Trash2,
} from '@lucide/vue';
import { computed, onBeforeUnmount, ref, useTemplateRef, watch, type Ref } from 'vue';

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
 * With `manage`, the frames page's buttons (#11); that page owns the dialogs.
 * Without it, the dashboard's: Next, and a link to the frames page.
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

/** The kiosk page without the frame's token: the browser's own session opens it as a preview. */
const previewUrl = computed(() => `/kiosk/?frame=${frame.id}`);

const FRAME_DOT = { online: 'ok', offline: 'danger', never: 'idle' } as const;
const FRAME_TEXT = { online: 'Online', offline: 'Offline', never: 'Never seen' };
const AGENT_DOT = { connected: 'ok', disconnected: 'danger', none: 'idle' } as const;

const agentText = computed(() => {
  if (agent.value === 'connected') return 'Agent connected';
  if (agent.value === 'none') return 'No agent';
  return `Agent disconnected, last seen ${timeSince(frame.agent?.last_seen ?? null, now)}`;
});

/** Next does nothing on a pinned frame. */
const pinned = computed(() => manage && frame.content_mode === 'pinned');

/** `next` or `refresh`, to the kiosks that are connected right now. */
async function send(command: 'next' | 'refresh', busy: Ref<boolean>, done: string) {
  busy.value = true;
  try {
    await api.post(`/frames/${frame.id}/command`, { command });
    toasts.show('success', `${name.value}: ${done}`);
  } catch (e) {
    toasts.failure(e);
  } finally {
    busy.value = false;
  }
}

const skip = () => send('next', skipping, 'showing the next item');
const refresh = () => send('refresh', refreshing, 'refreshing');

// The menu closes on a click elsewhere and on Escape. Not a popover, like the
// account menu: that would sit in the top layer and need placing by script.
const menuOpen = ref(false);
const menuRoot = useTemplateRef('menuRoot');

function onDocClick(e: MouseEvent) {
  if (!menuRoot.value?.contains(e.target as Node)) menuOpen.value = false;
}

function onDocKey(e: KeyboardEvent) {
  if (e.key !== 'Escape') return;
  menuOpen.value = false;
  menuRoot.value?.querySelector('button')?.focus();
}

function listen(on: boolean) {
  const change = on ? document.addEventListener : document.removeEventListener;
  change.call(document, 'click', onDocClick as EventListener);
  change.call(document, 'keydown', onDocKey as EventListener);
}

watch(menuOpen, listen);
onBeforeUnmount(() => listen(false));

function pickReenroll() {
  // The clicked item leaves the document when the menu closes, and the
  // browser drops focus to <body> with it (#48). Hand focus back to the
  // menu's own button first, as on Escape.
  menuRoot.value?.querySelector('button')?.focus();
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
        v-if="!manage"
        class="buttons"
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
        <UiButton
          :href="previewUrl"
          title="Preview in a new tab"
          :aria-label="`Preview ${name}`"
          data-test="frame-preview"
        >
          <Eye
            :size="16"
            aria-hidden="true"
          />
          Preview
        </UiButton>
      </div>
      <template v-else>
        <div class="buttons">
          <UiButton
            :aria-label="`Configure ${name}`"
            @click="emit('configure', frame)"
          >
            <Settings
              :size="16"
              aria-hidden="true"
            />
            Configure
          </UiButton>
          <UiButton
            :disabled="agent !== 'connected'"
            :title="agent === 'connected' ? undefined : agentText"
            :aria-label="`Agent on ${name}`"
            @click="emit('agent', frame)"
          >
            <Cpu
              :size="16"
              aria-hidden="true"
            />
            Agent
          </UiButton>
        </div>
        <div class="buttons icons">
          <UiButton
            :href="previewUrl"
            title="Preview in a new tab"
            :aria-label="`Preview ${name}`"
            data-test="frame-preview"
          >
            <Eye
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            :busy="skipping"
            :disabled="pinned"
            :title="pinned ? 'This frame is pinned to one item' : 'Next item'"
            :aria-label="`Next item on ${name}`"
            @click="skip"
          >
            <SkipForward
              v-if="!skipping"
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            :busy="refreshing"
            title="Reload the frame's content"
            :aria-label="`Refresh ${name}`"
            @click="refresh"
          >
            <RefreshCw
              v-if="!refreshing"
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            title="Delete"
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
            class="menu-root"
          >
            <UiButton
              title="More"
              :aria-expanded="menuOpen"
              :aria-label="`More for ${name}`"
              @click="menuOpen = !menuOpen"
            >
              <MoreVertical
                :size="16"
                aria-hidden="true"
              />
            </UiButton>
            <div
              v-if="menuOpen"
              class="menu"
            >
              <button
                type="button"
                data-test="reenroll"
                @click="pickReenroll"
              >
                Re-enroll this frame
              </button>
            </div>
          </div>
        </div>
      </template>
    </div>
  </article>
</template>

<style scoped>
.frame {
  display: flex;
  flex-direction: column;
  min-width: 0;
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
  /* Clipped here and not on the card, which would cut off its menu. */
  overflow: hidden;
  border-radius: calc(var(--radius) - 1px) calc(var(--radius) - 1px) 0 0;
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
  flex-wrap: wrap;
  gap: 0.5rem;
}

.buttons > * {
  flex: 1;
}

.menu-root {
  position: relative;
}

.menu-root > .btn {
  width: 100%;
}

/* Upwards: below the last card is the phone's tab bar. */
.menu {
  position: absolute;
  right: 0;
  bottom: calc(100% + 0.25rem);
  z-index: 5;
  padding: 0.35rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--surface-2);
  box-shadow: 0 6px 24px rgb(0 0 0 / 45%);
}

.menu button {
  min-height: 2.75rem;
  padding: 0 0.75rem;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 0.9rem;
  white-space: nowrap;
  cursor: pointer;
}

.menu button:hover {
  background: var(--surface-3);
}
</style>
