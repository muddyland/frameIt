<script setup lang="ts">
/**
 * Configuring one frame (#11): what the legacy config modal had — name,
 * rotation, interval, what to show and whether the Now Playing bar may appear
 * — against `PATCH /frames/{id}`.
 *
 * The pinned picker lists the active items of the chosen type, as the settings
 * page does, plus the item this frame is pinned to even once it left the list,
 * so the form never silently changes what is pinned.
 */
import { computed, ref, watch } from 'vue';

import type { Frame } from '../api/types';
import { frameName } from '../frame';
import { useFramesStore } from '../stores/frames';
import { usePostersStore } from '../stores/posters';
import { useToastStore } from '../stores/toasts';
import { useTrailersStore } from '../stores/trailers';
import ThumbImage from './ThumbImage.vue';
import UiButton from './ui/UiButton.vue';
import UiField from './ui/UiField.vue';
import UiModal from './ui/UiModal.vue';
import UiToggle from './ui/UiToggle.vue';

const props = defineProps<{ open: boolean; frame: Frame | null }>();
const emit = defineEmits<{ close: [] }>();

const frames = useFramesStore();
const posters = usePostersStore();
const trailers = useTrailersStore();
const toasts = useToastStore();

// The picker lists load once with the page, as on the settings page: they are
// small, and the picker must be ready when the mode is switched.
void posters.load();
void trailers.refresh().catch(() => {});

const ROTATIONS = [
  { value: '0', label: '0° — Landscape (normal)' },
  { value: '90', label: '90° — Portrait (rotated right)' },
  { value: '180', label: '180° — Upside down' },
  { value: '270', label: '270° — Portrait (rotated left)' },
];

const name = computed(() => (props.frame ? frameName(props.frame) : ''));

const formName = ref('');
const rotation = ref('0');
const interval = ref('300');
/** Plain strings, as on the settings form: the select emits text, and the save narrows. */
const contentMode = ref('pool');
const pinnedType = ref('poster');
/** The item's id as a string, the way the picker compares; `''` is nothing. */
const pinnedId = ref('');
const showNowPlaying = ref(false);
const errors = ref<{ interval?: string; pinned?: string }>({});
const saving = ref(false);

/** Filled from the frame every time the dialog opens; a closed one keeps nothing. */
watch(
  () => props.open,
  (open) => {
    if (!open || !props.frame) return;
    const f = props.frame;
    formName.value = f.name ?? '';
    rotation.value = String(f.rotation);
    interval.value = String(f.interval_seconds);
    contentMode.value = f.content_mode;
    pinnedType.value = f.pinned_type ?? 'poster';
    pinnedId.value = f.pinned_id === null ? '' : String(f.pinned_id);
    showNowPlaying.value = f.show_now_playing;
    errors.value = {};
  },
);

/** What the picker shows for the chosen type; null while the list is not there. */
const library = computed(() => {
  if (pinnedType.value === 'trailer') {
    return (
      trailers.trailers?.map((t) => ({
        id: String(t.id),
        label: t.title,
        thumb: t.thumb_url,
        active: t.active,
      })) ?? null
    );
  }
  return (
    posters.posters?.map((p) => ({
      id: String(p.id),
      label: p.title_above || p.filename,
      thumb: p.url,
      active: p.active,
    })) ?? null
  );
});

/** The pinned item, kept visible even once it left the active list. */
const pinnedChoice = computed(() => {
  if (pinnedId.value === '') return null;
  const found = library.value?.find((c) => c.id === pinnedId.value);
  if (found) return found;
  return { id: pinnedId.value, label: `#${pinnedId.value} (no longer available)`, thumb: null, active: false };
});

const choices = computed(() => {
  const active = library.value?.filter((c) => c.active) ?? [];
  const pinned = pinnedChoice.value;
  if (pinned && !active.some((c) => c.id === pinned.id)) return [pinned, ...active];
  return active;
});

/** True when the frame is pinned to something the library no longer offers. */
const pinnedGone = computed(
  () =>
    contentMode.value === 'pinned' &&
    library.value !== null &&
    pinnedId.value !== '' &&
    !library.value.some((c) => c.id === pinnedId.value),
);

function choose(id: string) {
  pinnedId.value = pinnedId.value === id ? '' : id;
}

async function save() {
  const id = props.frame?.id;
  if (id === undefined) return;
  errors.value = {};
  const seconds = Number(interval.value);
  if (!Number.isInteger(seconds) || seconds < 10 || seconds > 86_400) {
    errors.value.interval = 'Must be a whole number of seconds, 10 to 86400.';
  }
  if (contentMode.value === 'pinned' && pinnedId.value === '') {
    errors.value.pinned = 'Pick an item to pin, or switch back to the pool.';
  }
  if (Object.keys(errors.value).length > 0) return;
  saving.value = true;
  try {
    await frames.patchFrame(id, {
      // The server trims and stores "" as no name at all.
      name: formName.value.trim(),
      rotation: Number(rotation.value),
      interval_seconds: seconds,
      content_mode: contentMode.value === 'pinned' ? 'pinned' : 'pool',
      pinned_type:
        contentMode.value === 'pinned'
          ? pinnedType.value === 'trailer'
            ? 'trailer'
            : 'poster'
          : null,
      pinned_id: contentMode.value === 'pinned' ? Number(pinnedId.value) : null,
      show_now_playing: showNowPlaying.value,
    });
    toasts.show('success', `${name.value}: saved`);
    emit('close');
  } catch (e) {
    toasts.failure(e);
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <UiModal
    :open="open"
    :title="`Configure — ${name}`"
    data-test="configure-dialog"
    @close="emit('close')"
  >
    <form
      v-if="frame"
      @submit.prevent="save"
    >
      <UiField
        v-model="formName"
        label="Name"
        hint="Empty means the frame is named after its hostname."
        data-test="name"
      />
      <UiField label="Rotation">
        <template #default="{ id, describedby }">
          <select
            :id="id"
            v-model="rotation"
            class="input"
            :aria-describedby="describedby"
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
        label="Refresh every (seconds)"
        hint="10 to 86400. The kiosk reloads its content this often."
        :error="errors.interval"
        type="number"
        min="10"
        max="86400"
        step="1"
        data-test="interval"
      />
      <UiField label="Content">
        <template #default="{ id, describedby }">
          <select
            :id="id"
            v-model="contentMode"
            class="input"
            :aria-describedby="describedby"
            data-test="content-mode"
          >
            <option value="pool">
              Pool — rotate through the active posters and trailers
            </option>
            <option value="pinned">
              Pinned — always show one poster or trailer
            </option>
          </select>
        </template>
      </UiField>
      <div
        v-if="contentMode === 'pinned'"
        data-test="pinned"
      >
        <UiField label="Pin a">
          <template #default="{ id, describedby }">
            <select
              :id="id"
              v-model="pinnedType"
              class="input"
              :aria-describedby="describedby"
              data-test="pinned-type"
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
        <p
          v-if="pinnedGone"
          class="alert warn"
          data-test="pinned-gone"
        >
          The pinned item is no longer in the library. Pick another one.
        </p>
        <ul
          class="picker"
          data-test="picker"
        >
          <li
            v-for="choice in choices"
            :key="choice.id"
          >
            <button
              type="button"
              class="pick"
              :class="{ chosen: pinnedId === choice.id }"
              :aria-pressed="pinnedId === choice.id"
              :data-test="`pick-${choice.id}`"
              @click="choose(choice.id)"
            >
              <ThumbImage
                :key="choice.thumb ?? ''"
                :src="choice.thumb"
              >
                <span
                  class="no-thumb"
                  aria-hidden="true"
                />
              </ThumbImage>
              <span class="pick-label">{{ choice.label }}</span>
            </button>
          </li>
        </ul>
        <p
          v-if="library === null"
          class="muted"
        >
          Loading the library…
        </p>
        <p
          v-else-if="choices.length === 0"
          class="muted"
        >
          No {{ pinnedType }}s in the library yet.
        </p>
        <p
          v-if="errors.pinned"
          class="alert"
          data-test="pinned-error"
        >
          {{ errors.pinned }}
        </p>
      </div>
      <UiToggle
        v-model="showNowPlaying"
        label="Show the Now Playing bar"
        data-test="now-playing"
      />
      <p class="muted hint">
        The bar names what is playing now, when the Now Playing webhook says so.
      </p>
      <div class="actions gap">
        <UiButton
          variant="ghost"
          type="button"
          @click="emit('close')"
        >
          Cancel
        </UiButton>
        <UiButton
          variant="primary"
          type="submit"
          :busy="saving"
          data-test="save"
        >
          Save
        </UiButton>
      </div>
    </form>
  </UiModal>
</template>

<style scoped>
.picker {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(7rem, 1fr));
  gap: 0.5rem;
  max-height: 16rem;
  margin: 0 0 1rem;
  padding: 0;
  overflow: auto;
  list-style: none;
}

.pick {
  display: flex;
  flex-direction: column;
  gap: 0.3rem;
  width: 100%;
  padding: 0.3rem;
  border: 2px solid transparent;
  border-radius: var(--radius-s);
  background: var(--bg);
  color: var(--text);
  font: inherit;
  font-size: 0.8rem;
  text-align: left;
  cursor: pointer;
}

.pick.chosen {
  border-color: var(--accent-strong);
}

.pick img {
  width: 100%;
  height: 4.5rem;
  object-fit: cover;
  border-radius: var(--radius-s);
}

.no-thumb {
  display: block;
  width: 100%;
  height: 4.5rem;
  border-radius: var(--radius-s);
  background: var(--surface-3);
}

.pick-label {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.hint {
  margin: 0.35rem 0 0;
  font-size: 0.8rem;
}

.gap {
  margin-top: 1rem;
}
</style>