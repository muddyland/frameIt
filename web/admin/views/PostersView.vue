<script setup lang="ts">
import { Eye, Pencil, RotateCw, Trash2, Upload } from '@lucide/vue';
import { computed, onMounted, ref } from 'vue';

import PreviewDialog from '../components/PreviewDialog.vue';
import ThumbImage from '../components/ThumbImage.vue';
import UiBadge from '../components/ui/UiBadge.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiEmpty from '../components/ui/UiEmpty.vue';
import UiField from '../components/ui/UiField.vue';
import UiToggle from '../components/ui/UiToggle.vue';
import type { Poster } from '../api/types';
import { useInlineEdit } from '../inlineEdit';
import { posterPreview, type PreviewItem } from '../preview';
import { useConfirmStore } from '../stores/confirm';
import { usePostersStore } from '../stores/posters';
import { useToastStore } from '../stores/toasts';

const store = usePostersStore();
const confirm = useConfirmStore();
const toasts = useToastStore();

onMounted(() => {
  void store.load();
});

// ── Library list ───────────────────────────────────────────────────────────

const filter = ref('');
const filterActive = computed(() => filter.value.trim() !== '');

const shown = computed<Poster[]>(() => {
  const list = store.posters ?? [];
  const q = filter.value.trim().toLowerCase();
  if (!q) return list;
  return list.filter(
    (p) =>
      (p.title_above ?? '').toLowerCase().includes(q)
      || (p.title_below ?? '').toLowerCase().includes(q)
      || p.filename.toLowerCase().includes(q),
  );
});

/** The poster's name for dialogs: its banner text, or the file name. */
function posterLabel(p: Poster): string {
  return p.title_above || p.title_below || p.filename;
}

/**
 * How a banner title reads on the card. The two null-ish states must stay
 * distinguishable: `null` follows the settings default, `""` is blank on
 * purpose (legacy showed both as nothing).
 */
function titleClass(t: string | null): string {
  return t === null || t === '' ? 'muted title-placeholder' : '';
}
function titleText(t: string | null): string {
  if (t === null) return '↩ default';
  if (t === '') return '(blank)';
  return t;
}

// ── Preview ────────────────────────────────────────────────────────────────

const preview = ref<PreviewItem | null>(null);

// ── Active toggle ──────────────────────────────────────────────────────────
// The switch is controlled: it shows the server's value, and a failed PATCH
// re-renders it from the store (the key change below forces that).

const syncNonce = ref(0);
const toggling = ref(new Set<number>());

function toggleKey(p: Poster): string {
  return `${p.id}-${p.active}-${syncNonce.value}`;
}

async function setActive(p: Poster, active: boolean) {
  if (active === p.active || toggling.value.has(p.id)) return;
  toggling.value.add(p.id);
  try {
    await store.patch(p.id, { active });
  } catch (e) {
    syncNonce.value += 1;
    toasts.failure(e);
  } finally {
    toggling.value.delete(p.id);
  }
}

// ── Inline edit: the banner text, keeping null and "" apart ───────────────
// One card at a time turns into the form.

const { editingId, formId, buttonId, open, close, closer, refocus } = useInlineEdit();
const editAbove = ref('');
const editBelow = ref('');
const editAboveDefault = ref(false);
const editBelowDefault = ref(false);
const savingEdit = ref(false);

function openEdit(p: Poster) {
  editAboveDefault.value = p.title_above === null;
  editAbove.value = p.title_above ?? '';
  editBelowDefault.value = p.title_below === null;
  editBelow.value = p.title_below ?? '';
  void open(p.id);
}

async function saveEdit(p: Poster) {
  if (savingEdit.value) return;
  savingEdit.value = true;
  const closeForm = closer();
  try {
    await store.patch(p.id, {
      // Checked means the settings default (null); unchecked and empty is a
      // deliberate blank (""), which only PATCH can store.
      title_above: editAboveDefault.value ? null : editAbove.value.trim(),
      title_below: editBelowDefault.value ? null : editBelow.value.trim(),
    });
    // The save can land late: by then another form may be open, on this
    // poster or another, and only the form that was saved closes with its
    // answer.
    closeForm();
    toasts.show('success', 'Poster updated.');
  } catch (e) {
    toasts.failure(e);
  } finally {
    savingEdit.value = false;
    void refocus();
  }
}

// ── Delete ─────────────────────────────────────────────────────────────────

async function removePoster(p: Poster) {
  const ok = await confirm.ask({
    title: `Delete “${posterLabel(p)}”?`,
    message: 'This cannot be undone. The image file will also be removed.',
    action: 'Delete',
    danger: true,
  });
  if (!ok) return;
  try {
    await store.remove(p.id);
    toasts.show('success', 'Poster deleted.');
  } catch (e) {
    toasts.failure(e);
  }
}

// ── Upload ─────────────────────────────────────────────────────────────────

const fileInput = ref<HTMLInputElement | null>(null);
const selected = ref<File[]>([]);
const titleAbove = ref('');
const titleBelow = ref('');
const uploading = ref(false);
const progress = ref<{ done: number; total: number } | null>(null);
const uploadErrors = ref<string[]>([]);

function onFiles(chosen: FileList | null) {
  selected.value = chosen ? [...chosen] : [];
  uploadErrors.value = [];
}

function clearUploadForm() {
  selected.value = [];
  titleAbove.value = '';
  titleBelow.value = '';
  uploadErrors.value = [];
  if (fileInput.value) fileInput.value.value = '';
}

async function upload() {
  // Enter in the fields and a click can overlap; never send a batch twice.
  if (uploading.value || selected.value.length === 0) return;
  uploading.value = true;
  uploadErrors.value = [];
  progress.value = { done: 0, total: selected.value.length };
  try {
    // One request per file: the server takes a single `file` each time.
    const outcomes = await store.upload(
      selected.value,
      { titleAbove: titleAbove.value, titleBelow: titleBelow.value, active: true },
      (done, total) => {
        progress.value = { done, total };
      },
    );
    const failed = outcomes.filter((o) => !o.ok);
    uploadErrors.value = failed.map((o) => `${o.name}: ${o.error ?? 'upload failed'}`);
    const okCount = outcomes.length - failed.length;
    if (failed.length === 0) {
      toasts.show('success', `${outcomes.length} ${outcomes.length === 1 ? 'poster' : 'posters'} uploaded.`);
      clearUploadForm();
    } else if (okCount > 0) {
      toasts.show('info', `${okCount} uploaded, ${failed.length} failed.`);
      // Outcomes are in selection order; two files may share a name.
      selected.value = selected.value.filter((_, i) => !outcomes[i]?.ok);
      if (fileInput.value) fileInput.value.value = '';
    }
  } finally {
    uploading.value = false;
    progress.value = null;
  }
}

// ── Drag to reorder ────────────────────────────────────────────────────────
// Native HTML5 drag events over the store's preview/commit pair: the card
// under the pointer moves the dragged poster in the local list while
// dragging, and the order goes to the server when the drag ends. A failed
// commit reloads, so the grid shows the server's order again.

const dragId = ref<number | null>(null);

function onDragStart(event: DragEvent, p: Poster) {
  // A filtered grid or an open edit form must not reorder: the note says so,
  // and the browser still makes the card's image draggable, whose dragstart
  // bubbles here.
  if (filterActive.value || editingId.value !== null) return;
  dragId.value = p.id;
  event.dataTransfer?.setData('text/plain', String(p.id));
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
}

function onDragOver(event: DragEvent, p: Poster) {
  const id = dragId.value;
  if (id === null) return;
  // Accept the drop on every card, the dragged one included: after the
  // preview moves it, it is the one under the pointer.
  event.preventDefault();
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
  if (id === p.id) return;
  // The dragged poster takes the hovered one's place. In a grid that reads
  // right in both directions, along a row and across rows. (Dragging is off
  // while a filter is set, so this is the whole list.)
  const index = shown.value.findIndex((x) => x.id === p.id);
  if (index >= 0) store.previewMove(id, index);
}

/** The gaps between cards are part of the grid: a drop there is not a cancel. */
function onGridDragOver(event: DragEvent) {
  if (dragId.value !== null) event.preventDefault();
}

async function onDragEnd(event: DragEvent) {
  if (dragId.value === null) return;
  dragId.value = null;
  // Escape, or a drop outside the grid: put the server's order back.
  if (event.dataTransfer?.dropEffect === 'none') {
    store.cancelOrder();
    return;
  }
  try {
    await store.commitOrder();
  } catch (e) {
    toasts.failure(e);
  }
}
</script>

<template>
  <header class="head">
    <h1>Posters</h1>
    <p
      v-if="store.posters"
      class="muted"
      data-test="poster-count"
    >
      {{ store.posters.length }} {{ store.posters.length === 1 ? 'poster' : 'posters' }} in the library.
    </p>
  </header>

  <p
    v-if="store.error"
    class="alert"
    role="alert"
    data-test="load-error"
  >
    Couldn't load posters: {{ store.error }}
    <UiButton @click="store.load()">
      Try again
    </UiButton>
  </p>

  <p
    v-if="!store.posters && !store.error"
    class="muted"
    data-test="loading"
  >
    Loading…
  </p>

  <!-- A failed reload keeps the last good list and the forms on screen. -->
  <template v-if="store.posters">
    <section class="card upload-card">
      <h2>Upload poster</h2>
      <p class="muted section-note">
        Leave the text fields blank to use the banner defaults from Settings.
      </p>
      <form
        class="upload-form"
        @submit.prevent="upload"
      >
        <UiField label="Image files">
          <template #default="{ id, describedby }">
            <input
              :id="id"
              ref="fileInput"
              class="input"
              type="file"
              multiple
              accept="image/jpeg,image/png,image/webp,image/gif"
              :aria-describedby="describedby"
              data-test="file-input"
              @change="onFiles(($event.target as HTMLInputElement).files)"
            >
          </template>
        </UiField>
        <UiField
          v-model="titleAbove"
          label="Text above"
          placeholder="Leave blank for the Settings default"
          maxlength="255"
          data-test="upload-title-above"
        />
        <UiField
          v-model="titleBelow"
          label="Text below"
          placeholder="Leave blank for the Settings default"
          maxlength="255"
          data-test="upload-title-below"
        />
        <div class="upload-actions">
          <UiButton
            type="submit"
            variant="primary"
            :busy="uploading"
            :disabled="selected.length === 0"
            data-test="upload"
          >
            <Upload
              :size="16"
              aria-hidden="true"
            />
            Upload{{ selected.length > 1 ? ` ${selected.length} files` : '' }}
          </UiButton>
          <p
            v-if="progress"
            class="muted"
            role="status"
            data-test="upload-progress"
          >
            Uploading {{ progress.done }} of {{ progress.total }}…
          </p>
        </div>
      </form>
      <ul
        v-if="uploadErrors.length"
        class="alert upload-errors"
        data-test="upload-errors"
      >
        <li
          v-for="err in uploadErrors"
          :key="err"
        >
          {{ err }}
        </li>
      </ul>
    </section>

    <div class="toolbar">
      <h2>
        Library
        <UiBadge
          v-if="store.posters"
          data-test="library-count"
        >
          {{ store.posters.length }}
        </UiBadge>
      </h2>
      <div class="toolbar-actions">
        <input
          v-model="filter"
          class="input filter"
          type="search"
          placeholder="Filter…"
          aria-label="Filter posters"
          data-test="filter"
        >
        <UiButton @click="store.load()">
          <RotateCw
            :size="16"
            aria-hidden="true"
          />
          Refresh
        </UiButton>
      </div>
    </div>
    <p
      v-if="filterActive"
      class="muted drag-note"
      data-test="drag-note"
    >
      Clear the filter to reorder by dragging.
    </p>
    <p
      v-else-if="store.posters?.length"
      class="muted drag-note"
    >
      Drag a poster to reorder it.
    </p>

    <UiEmpty
      v-if="store.posters && store.posters.length === 0"
      title="No posters yet"
      text="Upload one above to start the library."
    />
    <UiEmpty
      v-else-if="shown.length === 0"
      title="No posters match your filter"
    />
    <div
      v-else
      class="grid"
      data-test="poster-grid"
      @dragover="onGridDragOver"
      @drop.prevent
    >
      <div
        v-for="p in shown"
        :key="p.id"
        class="card poster-card"
        :class="{ dragging: dragId === p.id }"
        :draggable="!filterActive && editingId === null"
        data-test="poster-card"
        @dragstart="onDragStart($event, p)"
        @dragover="onDragOver($event, p)"
        @dragend="onDragEnd"
      >
        <!-- Not a button: Firefox starts no drag from one. The eye below is. -->
        <div
          class="poster-open"
          data-test="poster-image"
          @click="preview = posterPreview(p)"
        >
          <ThumbImage
            :key="p.url"
            :src="p.url"
            class="poster-img"
          >
            <span
              class="poster-img poster-img-fallback"
              aria-hidden="true"
            >?</span>
          </ThumbImage>
        </div>
        <form
          v-if="editingId === p.id"
          :id="formId"
          class="poster-edit"
          data-test="edit-form"
          @submit.prevent="saveEdit(p)"
          @keydown.esc="close()"
        >
          <UiField
            v-model="editAbove"
            label="Text above"
            :disabled="editAboveDefault"
            placeholder="Blank shows no text"
            maxlength="255"
            data-test="edit-above"
          />
          <UiToggle
            v-model="editAboveDefault"
            label="Default text"
            data-test="edit-above-default"
          />
          <UiField
            v-model="editBelow"
            label="Text below"
            :disabled="editBelowDefault"
            placeholder="Blank shows no text"
            maxlength="255"
            data-test="edit-below"
          />
          <UiToggle
            v-model="editBelowDefault"
            label="Default text"
            data-test="edit-below-default"
          />
          <p class="muted section-note">
            Default text follows Settings. Unticked and empty shows no text.
          </p>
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
          <div class="poster-body">
            <p
              class="poster-title"
              :class="titleClass(p.title_above)"
              data-test="title-above"
            >
              {{ titleText(p.title_above) }}
            </p>
            <p
              class="poster-title"
              :class="titleClass(p.title_below)"
              data-test="title-below"
            >
              {{ titleText(p.title_below) }}
            </p>
            <UiBadge
              :tone="p.active ? 'ok' : 'neutral'"
              data-test="active-badge"
            >
              {{ p.active ? 'Active' : 'Inactive' }}
            </UiBadge>
          </div>
          <div class="poster-actions">
            <UiToggle
              :key="toggleKey(p)"
              :model-value="p.active"
              label="Active"
              :disabled="toggling.has(p.id)"
              data-test="active-toggle"
              @update:model-value="setActive(p, $event)"
            />
            <div class="poster-buttons">
              <UiButton
                title="View the whole poster"
                :aria-label="`View ${posterLabel(p)}`"
                data-test="view"
                @click="preview = posterPreview(p)"
              >
                <Eye
                  :size="16"
                  aria-hidden="true"
                />
              </UiButton>
              <UiButton
                :id="buttonId(p.id)"
                :aria-label="`Edit ${posterLabel(p)}`"
                data-test="edit"
                @click="openEdit(p)"
              >
                <Pencil
                  :size="16"
                  aria-hidden="true"
                />
              </UiButton>
              <UiButton
                variant="danger"
                :aria-label="`Delete ${posterLabel(p)}`"
                data-test="delete"
                @click="removePoster(p)"
              >
                <Trash2
                  :size="16"
                  aria-hidden="true"
                />
              </UiButton>
            </div>
          </div>
        </template>
      </div>
    </div>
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

.upload-card {
  margin-bottom: 1.25rem;
}

.upload-form {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
  gap: 0 1rem;
  align-items: end;
}

.upload-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: center;
  margin-bottom: 1rem;
}

.upload-errors {
  margin: 1rem 0 0;
  padding: 0.75rem 1rem 0.75rem 2.25rem;
  list-style: disc;
}

.upload-errors li + li {
  margin-top: 0.25rem;
}

.toolbar {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 0.5rem;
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

.drag-note {
  margin: 0 0 0.75rem;
  font-size: 0.82rem;
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(11rem, 100%), 1fr));
  gap: 1rem;
}

.poster-card {
  display: flex;
  flex-direction: column;
  padding: 0;
  overflow: hidden;
}

.poster-card.dragging {
  opacity: 0.5;
}

.poster-open {
  cursor: zoom-in;
}

.poster-img {
  display: block;
  width: 100%;
  height: 9rem;
  object-fit: cover;
  background: var(--surface-2);
}

.poster-img-fallback {
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--muted);
  font-size: 2rem;
}

.poster-body {
  display: flex;
  flex-direction: column;
  gap: 0.3rem;
  padding: 0.6rem 0.75rem 0;
}

.poster-title {
  margin: 0;
  overflow: hidden;
  font-size: 0.85rem;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.title-placeholder {
  font-style: italic;
}

.poster-body > :last-child {
  align-self: flex-start;
  margin-top: 0.15rem;
}

.poster-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: center;
  justify-content: space-between;
  padding: 0.6rem 0.75rem 0.75rem;
}

.poster-buttons {
  display: flex;
  gap: 0.4rem;
  margin-left: auto;
}

.poster-edit {
  padding: 0.75rem;
}

.poster-edit .section-note {
  margin: 0.5rem 0 0.75rem;
}

.edit-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  justify-content: flex-end;
}
</style>