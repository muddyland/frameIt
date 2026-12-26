<script setup lang="ts">
import { Clapperboard, Pencil, Play, Plus, RotateCw, Trash2 } from '@lucide/vue';
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';

import PreviewDialog from '../components/PreviewDialog.vue';
import ThumbImage from '../components/ThumbImage.vue';
import UiBadge from '../components/ui/UiBadge.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiEmpty from '../components/ui/UiEmpty.vue';
import UiField from '../components/ui/UiField.vue';
import UiToggle from '../components/ui/UiToggle.vue';
import type { Trailer, TrailerCacheStatus } from '../api/types';
import { useInlineEdit } from '../inlineEdit';
import { trailerPreview, type PreviewItem } from '../preview';
import { useConfirmStore } from '../stores/confirm';
import { useToastStore } from '../stores/toasts';
import { useTrailersStore } from '../stores/trailers';

const store = useTrailersStore();
const confirm = useConfirmStore();
const toasts = useToastStore();

// Polls while anything is pending or downloading; the unmount stops it.
onMounted(() => {
  void store.refresh().catch(() => {
    // The banner shows it.
  });
  store.start();
});
onBeforeUnmount(() => store.stop());

// ── List ───────────────────────────────────────────────────────────────────

const filter = ref('');

const shown = computed<Trailer[]>(() => {
  const list = store.trailers ?? [];
  const q = filter.value.trim().toLowerCase();
  if (!q) return list;
  return list.filter(
    (t) => t.title.toLowerCase().includes(q) || t.youtube_id.toLowerCase().includes(q),
  );
});

/** The badge for a download state; `null` (just added or cleared) is pending. */
function cacheBadge(status: TrailerCacheStatus | null): { tone: 'ok' | 'warn' | 'danger' | 'neutral'; text: string } {
  switch (status) {
    case 'ready':
      return { tone: 'ok', text: 'Cached' };
    case 'downloading':
      return { tone: 'warn', text: 'Downloading' };
    case 'error':
      return { tone: 'danger', text: 'Cache error' };
    default:
      return { tone: 'neutral', text: 'Pending' };
  }
}

function thumbLink(t: Trailer): string {
  return `https://youtu.be/${t.youtube_id}`;
}

// ── Preview ────────────────────────────────────────────────────────────────

const preview = ref<PreviewItem | null>(null);

// ── Active toggle (controlled, like the posters page) ─────────────────────

const syncNonce = ref(0);
const toggling = ref(new Set<number>());

function toggleKey(t: Trailer): string {
  return `${t.id}-${t.active}-${syncNonce.value}`;
}

async function setActive(t: Trailer, active: boolean) {
  if (active === t.active || toggling.value.has(t.id)) return;
  toggling.value.add(t.id);
  try {
    await store.patch(t.id, { active });
  } catch (e) {
    syncNonce.value += 1;
    toasts.failure(e);
  } finally {
    toggling.value.delete(t.id);
  }
}

// ── Inline title edit ──────────────────────────────────────────────────────
// One row at a time turns into the form, like the posters page. A failed
// save keeps the form and its text: the title is the point of the edit,
// and losing it to a retry would mean typing the correction all over.

const { editingId, formId, buttonId, open, close, closer, refocus } = useInlineEdit();
const editTitle = ref('');
const editTitleError = ref('');
const savingEdit = ref(false);

function openEdit(t: Trailer) {
  editTitle.value = t.title;
  editTitleError.value = '';
  void open(t.id);
}

async function saveEdit(t: Trailer) {
  // Enter in the field and a click can overlap; never send twice.
  if (savingEdit.value) return;
  editTitleError.value = '';
  const name = editTitle.value.trim();
  if (name === '') {
    editTitleError.value = 'Give the trailer a title.';
    return;
  }
  savingEdit.value = true;
  const closeForm = closer();
  try {
    await store.patch(t.id, { title: name });
    // The save can land late: by then another form may be open, on this row
    // or another, and only the form that was saved closes with its answer.
    closeForm();
    toasts.show('success', 'Title updated.');
  } catch (e) {
    toasts.failure(e);
  } finally {
    savingEdit.value = false;
    void refocus();
  }
}

// ── Add ────────────────────────────────────────────────────────────────────

const urlOrId = ref('');
const title = ref('');
const urlError = ref('');
const titleError = ref('');
const adding = ref(false);

async function addTrailer() {
  // Enter in the fields and a click can overlap; never add twice.
  if (adding.value) return;
  urlError.value = '';
  titleError.value = '';
  const url = urlOrId.value.trim();
  const name = title.value.trim();
  if (url === '') {
    urlError.value = 'Paste a YouTube URL or video ID.';
    return;
  }
  if (name === '') {
    titleError.value = 'Give the trailer a title.';
    return;
  }
  adding.value = true;
  try {
    const { existed } = await store.add(url, name);
    toasts.show(
      'success',
      existed ? 'That video is already in the library.' : 'Trailer added — the download is queued.',
    );
    urlOrId.value = '';
    title.value = '';
  } catch (e) {
    // The server names the problem, e.g. “could not find a YouTube video id”.
    toasts.failure(e);
  } finally {
    adding.value = false;
  }
}

// ── Cache and delete ───────────────────────────────────────────────────────

const clearing = ref(new Set<number>());

async function clearCache(t: Trailer) {
  if (clearing.value.has(t.id)) return;
  clearing.value.add(t.id);
  try {
    await store.clearCache(t.id);
    // Clearing also queues a new download, which the poll then watches.
    toasts.show('info', 'Cache cleared — re-downloading.');
  } catch (e) {
    toasts.failure(e);
  } finally {
    clearing.value.delete(t.id);
  }
}

async function removeTrailer(t: Trailer) {
  const ok = await confirm.ask({
    title: `Remove “${t.title}”?`,
    message: 'This removes the trailer and any cached video files.',
    action: 'Remove',
    danger: true,
  });
  if (!ok) return;
  try {
    await store.remove(t.id);
    toasts.show('success', 'Trailer removed.');
  } catch (e) {
    toasts.failure(e);
  }
}
</script>

<template>
  <header class="head">
    <h1>Trailers</h1>
    <p
      v-if="store.trailers"
      class="muted"
      data-test="trailer-count"
    >
      {{ store.trailers.length }} {{ store.trailers.length === 1 ? 'trailer' : 'trailers' }} in the library.
    </p>
  </header>

  <p
    v-if="store.error"
    class="alert"
    role="alert"
    data-test="load-error"
  >
    Couldn't load trailers: {{ store.error }}
    <UiButton @click="store.refresh().catch(() => {})">
      Try again
    </UiButton>
  </p>

  <p
    v-if="!store.trailers && !store.error"
    class="muted"
    data-test="loading"
  >
    Loading…
  </p>

  <!-- A failed reload keeps the last good list and the forms on screen. -->
  <template v-if="store.trailers">
    <section class="card add-card">
      <h2>Add trailer</h2>
      <p class="muted section-note">
        A YouTube URL or the bare video ID. The title is required; the download is queued at once.
      </p>
      <form
        class="add-form"
        @submit.prevent="addTrailer"
      >
        <UiField
          v-model="urlOrId"
          label="YouTube URL or video ID"
          placeholder="https://www.youtube.com/watch?v=… or dQw4w9WgXcQ"
          maxlength="2048"
          :error="urlError"
          data-test="url-input"
        />
        <UiField
          v-model="title"
          label="Title"
          placeholder="Movie title"
          maxlength="255"
          :error="titleError"
          data-test="title-input"
        />
        <div class="add-actions">
          <UiButton
            type="submit"
            variant="primary"
            :busy="adding"
            data-test="add"
          >
            <Plus
              :size="16"
              aria-hidden="true"
            />
            Add
          </UiButton>
        </div>
      </form>
    </section>

    <div class="toolbar">
      <h2>
        Library
        <UiBadge
          v-if="store.trailers"
          data-test="library-count"
        >
          {{ store.trailers.length }}
        </UiBadge>
      </h2>
      <div class="toolbar-actions">
        <input
          v-model="filter"
          class="input filter"
          type="search"
          placeholder="Filter…"
          aria-label="Filter trailers"
          data-test="filter"
        >
        <UiButton @click="store.refresh().catch(() => {})">
          <RotateCw
            :size="16"
            aria-hidden="true"
          />
          Refresh
        </UiButton>
      </div>
    </div>

    <UiEmpty
      v-if="store.trailers && store.trailers.length === 0"
      title="No trailers yet"
      text="Add one above to queue its download."
    />
    <UiEmpty
      v-else-if="shown.length === 0"
      title="No trailers match your filter"
    />
    <ul
      v-else
      class="list"
      data-test="trailer-list"
    >
      <li
        v-for="t in shown"
        :key="t.id"
        class="card row"
        data-test="trailer-row"
      >
        <button
          type="button"
          class="thumb-open"
          title="Play"
          :aria-label="`Play ${t.title}`"
          data-test="play"
          @click="preview = trailerPreview(t)"
        >
          <ThumbImage
            :key="t.thumb_url"
            :src="t.thumb_url"
            class="thumb"
          >
            <span
              class="thumb thumb-fallback"
              aria-hidden="true"
            >
              <Clapperboard :size="20" />
            </span>
          </ThumbImage>
          <span
            class="play-sign"
            aria-hidden="true"
          ><Play :size="18" /></span>
        </button>
        <div class="what">
          <form
            v-if="editingId === t.id"
            :id="formId"
            class="edit-form"
            data-test="edit-form"
            @submit.prevent="saveEdit(t)"
            @keydown.esc="close()"
          >
            <UiField
              v-model="editTitle"
              label="Title"
              maxlength="255"
              :error="editTitleError"
              data-test="edit-title"
            />
            <div class="edit-actions">
              <UiButton @click="close()">
                Cancel
              </UiButton>
              <UiButton
                type="submit"
                variant="primary"
                :busy="savingEdit"
                data-test="save-edit"
              >
                Save
              </UiButton>
            </div>
          </form>
          <template v-else>
            <p class="title-line">
              <span
                class="name"
                data-test="trailer-title"
              >{{ t.title }}</span>
              <UiBadge
                :tone="cacheBadge(t.cache_status).tone"
                data-test="cache-badge"
              >
                {{ cacheBadge(t.cache_status).text }}
              </UiBadge>
              <UiBadge
                :tone="t.active ? 'ok' : 'neutral'"
                data-test="active-badge"
              >
                {{ t.active ? 'Active' : 'Inactive' }}
              </UiBadge>
            </p>
            <p class="meta muted">
              <a
                :href="thumbLink(t)"
                target="_blank"
                rel="noopener noreferrer"
                data-test="video-link"
              >{{ t.youtube_id }}</a>
              <template v-if="t.download_attempts > 0 || t.last_error">
                <span
                  v-if="t.download_attempts > 0"
                  data-test="attempts"
                >{{ t.download_attempts }} {{ t.download_attempts === 1 ? 'attempt' : 'attempts' }}</span>
                <span
                  v-if="t.last_error"
                  class="error"
                  data-test="last-error"
                >last error: {{ t.last_error }}</span>
              </template>
            </p>
          </template>
        </div>
        <div class="row-actions">
          <UiToggle
            :key="toggleKey(t)"
            :model-value="t.active"
            label="Active"
            :disabled="toggling.has(t.id)"
            data-test="active-toggle"
            @update:model-value="setActive(t, $event)"
          />
          <UiButton
            v-if="editingId !== t.id"
            :id="buttonId(t.id)"
            :aria-label="`Edit ${t.title}`"
            data-test="edit"
            @click="openEdit(t)"
          >
            <Pencil
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
          <UiButton
            :busy="clearing.has(t.id)"
            title="Clears the cached files and queues a new download"
            data-test="clear-cache"
            @click="clearCache(t)"
          >
            Clear &amp; re-download
          </UiButton>
          <UiButton
            variant="danger"
            :aria-label="`Remove ${t.title}`"
            data-test="delete"
            @click="removeTrailer(t)"
          >
            <Trash2
              :size="16"
              aria-hidden="true"
            />
          </UiButton>
        </div>
      </li>
    </ul>
  </template>

  <PreviewDialog
    :item="preview"
    @close="preview = null"
  />
</template>

<style scoped>
.head {
  margin-bottom: 1.25rem;
}

.head p {
  margin: 0.15rem 0 0;
}

.card {
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  padding: 1.25rem;
}

.card h2 {
  margin: 0 0 0.25rem;
  font-size: 1.05rem;
}

.section-note {
  margin: 0 0 1rem;
  font-size: 0.85rem;
}

.add-card {
  margin-bottom: 1.25rem;
}

.add-form {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
  gap: 0 1rem;
  align-items: end;
}

.add-actions {
  margin-bottom: 1rem;
}

.toolbar {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 0.75rem;
}

.toolbar h2 {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  margin: 0;
  font-size: 1.05rem;
}

.toolbar-actions {
  display: flex;
  gap: 0.5rem;
  align-items: center;
}

.filter {
  width: 10rem;
}

.list {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem 1rem;
  align-items: center;
  padding: 0.75rem 1rem;
}

.thumb-open {
  position: relative;
  flex: none;
  padding: 0;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  cursor: pointer;
}

.play-sign {
  position: absolute;
  inset: 0;
  display: grid;
  width: 2.25rem;
  height: 2.25rem;
  margin: auto;
  place-items: center;
  border-radius: 50%;
  background: rgb(0 0 0 / 65%);
  color: #fff;
}

.thumb-open:hover .play-sign {
  background: var(--accent-strong);
}

.thumb {
  display: block;
  flex: none;
  width: 6.5rem;
  height: 4rem;
  border-radius: var(--radius-s);
  object-fit: cover;
  background: var(--surface-2);
}

.thumb-fallback {
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--muted);
}

.what {
  flex: 1 1 14rem;
  min-width: 0;
}

.title-line {
  display: flex;
  flex-wrap: wrap;
  gap: 0.4rem;
  align-items: center;
  margin: 0 0 0.2rem;
}

.name {
  overflow: hidden;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.edit-form .field {
  margin-bottom: 0.5rem;
}

.edit-actions {
  display: flex;
  gap: 0.5rem;
  justify-content: flex-end;
}

.meta {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 0.9rem;
  margin: 0;
  font-size: 0.85rem;
}

.meta a {
  color: inherit;
}

.error {
  color: var(--danger);
  /* The last error is up to 255 characters of yt-dlp output, often a bare
     URL: it must wrap inside the card, not widen the page. */
  overflow-wrap: anywhere;
}

.row-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: center;
  margin-left: auto;
}
</style>