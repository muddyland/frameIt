<script setup lang="ts">
import { RotateCw } from '@lucide/vue';
import { computed, onMounted, onUnmounted, ref } from 'vue';

import FrameCard from '../components/FrameCard.vue';
import ThumbImage from '../components/ThumbImage.vue';
import UiBadge from '../components/ui/UiBadge.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiEmpty from '../components/ui/UiEmpty.vue';
import { timeSince } from '../format';
import { agentStatus, contentLabel, frameStatus } from '../frame';
import { useFramesStore } from '../stores/frames';

type Tone = 'ok' | 'warn' | 'danger' | '';
interface Stat {
  label: string;
  value: string;
  tone: Tone;
}

const store = useFramesStore();
const refreshing = ref(false);
const now = computed(() => store.updatedAt ?? Date.now());

onMounted(store.start);
onUnmounted(store.stop);

async function refresh() {
  refreshing.value = true;
  await store.refresh();
  refreshing.value = false;
}

/** "All 3" or "2 / 3", the way the old dashboard put it. */
function outOf(n: number, total: number): string {
  return n === total ? `All ${total}` : `${n} / ${total}`;
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? '' : 's'}`;
}

const frameStats = computed<Stat[]>(() => {
  const frames = store.frames;
  if (!frames) return [];
  const online = frames.filter((f) => frameStatus(f, now.value) === 'online').length;
  const agents = frames.filter((f) => agentStatus(f) !== 'none');
  const connected = agents.filter((f) => agentStatus(f) === 'connected').length;
  const updates = agents.filter((f) => f.agent?.update_available).length;
  return [
    {
      label: 'Frames online',
      value: frames.length ? outOf(online, frames.length) : '0',
      tone: !frames.length ? '' : online < frames.length ? 'danger' : 'ok',
    },
    {
      label: 'Agents connected',
      value: agents.length ? outOf(connected, agents.length) : '–',
      tone: !agents.length ? '' : connected < agents.length ? 'danger' : 'ok',
    },
    {
      label: 'Agent updates',
      value: !agents.length ? '–' : updates ? String(updates) : 'Up to date',
      tone: updates ? 'warn' : '',
    },
  ];
});

const contentStats = computed<Stat[]>(() => {
  const s = store.summary;
  if (!s) return [];
  return [
    {
      label: `${plural(s.posters_active, 'poster')} · ${plural(s.trailers_active, 'trailer')}`,
      value: `${s.posters_active + s.trailers_active} in pool`,
      tone: '',
    },
    {
      label: 'Trailers cached',
      value: s.trailers_total ? outOf(s.trailers_ready, s.trailers_total) : '–',
      tone: s.trailers_error ? 'danger' : s.trailers_ready < s.trailers_total ? 'warn' : '',
    },
    { label: 'Open enrollment tokens', value: String(s.tokens_unused), tone: '' },
  ];
});

const stats = computed(() => [...frameStats.value, ...contentStats.value]);
</script>

<template>
  <header class="head">
    <h1>Dashboard</h1>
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
  </header>

  <p
    v-if="store.error"
    class="alert warn"
    role="alert"
    data-test="stale"
  >
    Couldn't refresh: {{ store.error }}.
    <template v-if="store.updatedAt">
      Showing what was there at {{ new Date(store.updatedAt).toLocaleTimeString() }}.
    </template>
  </p>

  <dl
    v-if="stats.length"
    class="stats"
  >
    <div
      v-for="s in stats"
      :key="s.label"
    >
      <dt class="muted">
        {{ s.label }}
      </dt>
      <dd :class="s.tone">
        {{ s.value }}
      </dd>
    </div>
  </dl>

  <p
    v-if="!store.frames && !store.error"
    class="muted"
  >
    Loading…
  </p>
  <UiEmpty
    v-else-if="store.frames?.length === 0"
    title="No frames yet"
    text="Add a frame to get an install command for its Raspberry Pi."
  >
    <UiButton
      variant="primary"
      :to="{ name: 'frames' }"
    >
      Go to Frames
    </UiButton>
  </UiEmpty>
  <div
    v-else-if="store.frames"
    class="frames"
  >
    <FrameCard
      v-for="f in store.frames"
      :key="f.id"
      :frame="f"
      :now="now"
    />
  </div>

  <section
    v-if="store.summary"
    class="activity"
  >
    <h2>Recent activity</h2>
    <p
      v-if="!store.summary.activity.length"
      class="muted"
    >
      Nothing has been shown yet.
    </p>
    <ul v-else>
      <li
        v-for="(a, i) in store.summary.activity"
        :key="i"
      >
        <span class="thumb">
          <ThumbImage
            :key="a.thumb_url ?? ''"
            :src="a.thumb_url"
          />
        </span>
        <span class="what">
          <span class="title">{{ a.title || 'Untitled' }}</span>
          <span class="muted">{{ a.frame_name }}, {{ timeSince(a.shown_at, now) }}</span>
        </span>
        <UiBadge :tone="a.content_type === 'trailer' ? 'accent' : 'neutral'">
          {{ contentLabel(a.content_type) }}
        </UiBadge>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1rem;
  margin-bottom: 1.25rem;
}

.stats {
  display: grid;
  /* Six tiles: one row, two rows of three, or three of two. Never one left over. */
  grid-template-columns: repeat(6, 1fr);
  gap: 0.75rem;
  margin: 0 0 1.5rem;
}

.stats > div {
  display: flex;
  flex-direction: column-reverse;
  padding: 0.75rem 1rem;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
}

dt {
  font-size: 0.82rem;
}

dd {
  margin: 0;
  font-size: 1.35rem;
  font-weight: 700;
}

dd.ok {
  color: var(--ok);
}

dd.warn {
  color: var(--warn);
}

dd.danger {
  color: var(--danger);
}

.frames {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(19rem, 100%), 1fr));
  gap: 1rem;
}

.activity {
  margin-top: 2rem;
}

.activity ul {
  margin: 0;
  padding: 0;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  list-style: none;
}

.activity li {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding: 0.6rem 1rem;
}

.activity li + li {
  border-top: 1px solid var(--border);
}

.thumb {
  flex: none;
  width: 3rem;
  height: 2.1rem;
  overflow: hidden;
  border-radius: 0.2rem;
  background: var(--surface-3);
}

.thumb img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.what {
  display: flex;
  flex: 1;
  flex-direction: column;
  min-width: 0;
  font-size: 0.85rem;
}

.title {
  overflow: hidden;
  font-size: 0.92rem;
  text-overflow: ellipsis;
  white-space: nowrap;
}

@media (max-width: 75rem) {
  .stats {
    grid-template-columns: repeat(3, 1fr);
  }
}

@media (max-width: 45rem) {
  .stats {
    grid-template-columns: repeat(2, 1fr);
  }
}
</style>
