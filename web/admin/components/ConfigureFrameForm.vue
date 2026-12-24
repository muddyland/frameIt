<script setup lang="ts">
import { Film } from '@lucide/vue';
import { computed, ref, watch } from 'vue';

import { api } from '../api/client';
import type { Frame, Settings } from '../api/types';
import { frameName } from '../frame';
import { useFramesStore } from '../stores/frames';
import { usePostersStore } from '../stores/posters';
import { useToastStore } from '../stores/toasts';
import { useTrailersStore } from '../stores/trailers';
import { unmountSignal } from '../unmountSignal';
import ThumbImage from './ThumbImage.vue';
import UiButton from './ui/UiButton.vue';
import UiField from './ui/UiField.vue';
import UiToggle from './ui/UiToggle.vue';

/** One frame's settings (#11). The limits are those of `FIELDS` in frames.rs. */
const { frame } = defineProps<{ frame: Frame }>();
const emit = defineEmits<{ close: [] }>();

const ROTATIONS = [
  { value: 0, label: '0° — Landscape (normal)' },
  { value: 90, label: '90° — Portrait (rotated right)' },
  { value: 180, label: '180° — Upside down' },
  { value: 270, label: '270° — Portrait (rotated left)' },
];

const frames = useFramesStore();
const posters = usePostersStore();
const trailers = useTrailersStore();
const toasts = useToastStore();
const signal = unmountSignal();

void posters.load();
void trailers.refresh(signal).catch(() => {}); // Shown from `trailers.error`.

// Copied once: the list is polled, and must not overwrite what is being typed.
const name = ref(frame.name ?? '');
const rotation = ref(frame.rotation);
/** A number once it has been edited: that is what v-model makes of `type=number`. */
const interval = ref<string | number>(frame.interval_seconds);
const mode = ref(frame.content_mode);
const pinnedType = ref<'poster' | 'trailer'>(frame.pinned_type ?? 'poster');
const pinnedId = ref(frame.pinned_id);
const showNowPlaying = ref(frame.show_now_playing);

const errors = ref<{ interval?: string; pinned?: string }>({});
const saving = ref(false);
const loadingDefaults = ref(false);

interface Choice {
  id: number;
  label: string;
  thumb: string | null;
  active: boolean;
}

/** Everything of the chosen type; null until it is loaded. */
const library = computed<Choice[] | null>(() => {
  if (pinnedType.value === 'trailer') {
    return (
      trailers.trailers?.map((t) => ({ id: t.id, label: t.title, thumb: t.thumb_url, active: t.active })) ?? null
    );
  }
  return (
    posters.posters?.map((p) => ({
      id: p.id,
      label: p.title_above || p.filename,
      thumb: p.url,
      active: p.active,
    })) ?? null
  );
});
const libraryError = computed(() => (pinnedType.value === 'trailer' ? trailers.error : posters.error));

/** The active items, and the pinned one even when it no longer is: hiding it would hide what is set. */
const choices = computed<Choice[]>(() => {
  const all = library.value;
  if (!all) return [];
  const shown = all.filter((c) => c.active || c.id === pinnedId.value);
  if (pinnedId.value !== null && !all.some((c) => c.id === pinnedId.value)) {
    shown.unshift({ id: pinnedId.value, label: `#${pinnedId.value}`, thumb: null, active: false });
  }
  return shown;
});
const pinnedInactive = computed(() => choices.value.some((c) => c.id === pinnedId.value && !c.active));

watch([interval, pinnedId, mode], () => (errors.value = {}));

/** Posters and trailers are numbered separately, so an id means nothing for the other type. */
function changeType(e: Event) {
  pinnedType.value = (e.target as HTMLSelectElement).value as 'poster' | 'trailer';
  pinnedId.value = null;
}

/** Fills in what a new frame would get. Nothing is saved until Save. */
async function useDefaults() {
  loadingDefaults.value = true;
  try {
    const s = await api.get<Settings>('/settings', { signal, timeoutMs: 15_000 });
    rotation.value = s.default_rotation;
    interval.value = s.default_interval_seconds;
    mode.value = s.default_content_mode;
    if (s.default_content_mode === 'pinned') {
      pinnedType.value = s.default_pinned_type === 'trailer' ? 'trailer' : 'poster';
      pinnedId.value = s.default_pinned_id;
    }
  } catch (e) {
    toasts.failure(e);
  } finally {
    loadingDefaults.value = false;
  }
}

async function save() {
  if (saving.value) return;
  const seconds = Number(interval.value);
  const pinned = mode.value === 'pinned';
  errors.value = {};
  if (!Number.isInteger(seconds) || seconds < 10 || seconds > 86_400) {
    errors.value.interval = 'Must be a whole number from 10 to 86400.';
  }
  if (pinned && pinnedId.value === null) errors.value.pinned = 'Pick the item to show.';
  if (errors.value.interval || errors.value.pinned) return;

  saving.value = true;
  try {
    const updated = await frames.patchFrame(frame.id, {
      name: name.value,
      rotation: rotation.value,
      interval_seconds: seconds,
      content_mode: mode.value,
      pinned_type: pinned ? pinnedType.value : null,
      pinned_id: pinned ? pinnedId.value : null,
      show_now_playing: showNowPlaying.value,
    });
    toasts.show('success', `${frameName(updated)}: saved`);
    // Closed and reopened, maybe for another frame, while this was on its way.
    if (!signal.aborted) emit('close');
  } catch (e) {
    toasts.failure(e);
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <form @submit.prevent="save">
    <UiField
      v-model="name"
      label="Name"
      maxlength="255"
      hint="Empty: the hostname is shown instead."
      data-test="name"
    />
    <div class="pair">
      <UiField label="Rotation">
        <template #default="{ id }">
          <select
            :id="id"
            v-model="rotation"
            class="input"
            data-test="rotation"
          >
            <option
              v-for="r in ROTATIONS"
              :key="r.value"
              :value="r.value"
            >
              {{ r.label }}
            </option>
          </select>
        </template>
      </UiField>
      <UiField
        v-model="interval"
        label="Interval (seconds)"
        type="number"
        min="10"
        max="86400"
        required
        hint="How long each item stays, 10 to 86400."
        :error="errors.interval"
        data-test="interval"
      />
    </div>
    <div class="pair">
      <UiField label="Content">
        <template #default="{ id }">
          <select
            :id="id"
            v-model="mode"
            class="input"
            data-test="content-mode"
          >
            <option value="pool">
              Pool: all active posters and trailers
            </option>
            <option value="pinned">
              Pinned: one item
            </option>
          </select>
        </template>
      </UiField>
      <UiField
        v-if="mode === 'pinned'"
        label="Pinned type"
      >
        <template #default="{ id }">
          <select
            :id="id"
            :value="pinnedType"
            class="input"
            data-test="pinned-type"
            @change="changeType"
          >
            <option value="poster">
              Poster
            </option>
            <option value="trailer">
              Trailer
            </option>
          </select>
        </template>
      </UiField>
    </div>

    <fieldset
      v-if="mode === 'pinned'"
      data-test="picker"
    >
      <legend>Pinned item</legend>
      <p
        v-if="libraryError"
        class="alert"
      >
        Couldn't load the list: {{ libraryError }}
      </p>
      <p
        v-else-if="!library"
        class="muted"
      >
        Loading…
      </p>
      <p
        v-else-if="choices.length === 0"
        class="muted"
      >
        There are no active {{ pinnedType }}s.
      </p>
      <p
        v-if="pinnedInactive"
        class="alert warn"
        data-test="pinned-inactive"
      >
        The pinned {{ pinnedType }} is inactive or deleted, so the frame shows the pool.
      </p>
      <div class="picker">
        <label
          v-for="c in choices"
          :key="c.id"
          class="choice"
        >
          <input
            v-model="pinnedId"
            type="radio"
            name="pinned"
            class="visually-hidden"
            :value="c.id"
          >
          <span class="thumb">
            <ThumbImage
              :key="c.thumb ?? ''"
              :src="c.thumb"
            >
              <Film
                class="muted"
                :size="24"
                aria-hidden="true"
              />
            </ThumbImage>
          </span>
          <span
            class="label"
            :title="c.label"
          >{{ c.label }}</span>
        </label>
      </div>
      <p
        v-if="errors.pinned"
        class="error"
        role="alert"
        data-test="pinned-error"
      >
        {{ errors.pinned }}
      </p>
    </fieldset>

    <UiToggle
      v-model="showNowPlaying"
      label="Show “Now Playing” album art"
      data-test="now-playing"
    />
    <p class="muted note">
      While music plays, the frame shows the album art instead of its normal content. Needs the Now
      Playing webhook from Settings.
    </p>

    <div class="actions">
      <UiButton
        class="defaults"
        variant="ghost"
        :busy="loadingDefaults"
        data-test="use-defaults"
        @click="useDefaults"
      >
        Use defaults
      </UiButton>
      <UiButton @click="emit('close')">
        Cancel
      </UiButton>
      <UiButton
        type="submit"
        variant="primary"
        :busy="saving"
        data-test="save"
      >
        Save
      </UiButton>
    </div>
  </form>
</template>

<style scoped>
.pair {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
  gap: 0 1rem;
}

fieldset {
  min-width: 0;
  margin: 0 0 1rem;
  padding: 0;
  border: 0;
}

legend {
  margin-bottom: 0.35rem;
  padding: 0;
  font-size: 0.9rem;
}

.picker {
  /* The hidden radios are positioned; without this they scroll the dialog. */
  position: relative;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(7rem, 1fr));
  gap: 0.6rem;
  max-height: 18rem;
  padding: 0.2rem;
  overflow: auto;
}

.choice {
  position: relative;
  min-width: 0;
  overflow: hidden;
  border: 2px solid var(--border);
  border-radius: var(--radius-s);
  cursor: pointer;
}

.choice:has(:checked) {
  border-color: var(--accent);
}

.choice:has(:focus-visible) {
  outline: 2px solid var(--accent);
}

.thumb {
  display: grid;
  place-items: center;
  height: 5rem;
  background: var(--bg);
}

.thumb img {
  width: 100%;
  height: 5rem;
  object-fit: cover;
}

.label {
  display: block;
  padding: 0.25rem 0.4rem;
  overflow: hidden;
  font-size: 0.8rem;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.error {
  margin: 0.35rem 0 0;
  color: var(--danger);
  font-size: 0.82rem;
}

.note {
  margin: 0.25rem 0 1.25rem;
  font-size: 0.82rem;
}

.defaults {
  margin-right: auto;
}
</style>
