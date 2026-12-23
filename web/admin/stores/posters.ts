import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { Poster } from '../api/types';

const POLL_TIMEOUT_MS = 15_000;

/** What one file of an upload batch did. */
export interface UploadOutcome {
  name: string;
  ok: boolean;
  error: string | null;
}

/** Banner text for an upload: `null` uses the settings default, `""` is blank on purpose. */
export interface PosterTitles {
  title_above: string | null;
  title_below: string | null;
}

/** What `PATCH /posters/{id}` may change; a missing key is left alone. */
export type PosterChanges = Partial<PosterTitles> & { active?: boolean };

/**
 * The poster library (#12): the list, multi-file upload, drag-to-reorder and
 * the per-poster edits. Unlike the frames store there is no polling — the
 * list only changes through this page — so every mutation updates the list
 * from the server's answer, and a failed reorder goes back to the server's
 * order with a fresh load.
 */
export const usePostersStore = defineStore('posters', () => {
  /** Null until the first answer; kept on a failed load so the grid survives a blip. */
  const posters = ref<Poster[] | null>(null);
  /** The last load failed; `posters` is the last good answer. */
  const error = ref<string | null>(null);

  /** The ids in the order the server last reported, for the reorder rollback. */
  let serverOrder: number[] | null = null;

  /** Loads are numbered in the order they start; only the newest applied number counts. */
  let seq = 0;
  /** The highest load number whose answer has been written to the store. */
  let applied = 0;
  /**
   * True once a mutation has marked in-flight loads stale. The stale answer's
   * reload consumes it: dropping the answer alone would lose the work the
   * load was meant to bring in, posters uploaded while it ran, say.
   */
  let staleByChange = false;

  /** The order of the newest reorder still in flight. */
  let pending: number[] | null = null;
  /** Reorders are numbered as they are sent; the newest that succeeded sets serverOrder. */
  let sent = 0;
  let saved = 0;
  /** Reorders in flight, and whether any two of them have overlapped since there were none. */
  let inFlight = 0;
  let overlapped = false;

  /** Loads the library. Sets `error` and resolves; the view shows the banner. */
  async function load() {
    const n = ++seq;
    try {
      const list = await api.get<Poster[]>('/posters', { timeoutMs: POLL_TIMEOUT_MS });
      // A newer load has already answered, or a mutation landed while this
      // was in flight; this answer is older than what the store holds.
      if (n < applied) {
        await superseded();
        return;
      }
      applied = n;
      posters.value = list;
      serverOrder = list.map((p) => p.id);
      // The answer may predate a reorder in flight: keep the order being saved.
      if (pending) sortBy(pending);
      error.value = null;
    } catch (e) {
      if (n < applied) {
        await superseded();
        return;
      }
      applied = n;
      error.value = message(e);
    }
  }

  /**
   * A load was answered by a mutation rather than a newer load: load again, so
   * the list shows the mutation and the work this load was meant to bring
   * together. A newer load's answer needs no reload; it is already the newest.
   */
  async function superseded() {
    if (!staleByChange) return;
    staleByChange = false;
    await load();
  }

  /** Marks a mutation done: loads in flight were answered before it, so stale. */
  function changed() {
    applied = ++seq;
    staleByChange = true;
  }

  /**
   * Uploads one `POST /posters` per file — the server takes a single `file` —
   * in order, reporting `done` of `total` after each. A refused file does not
   * stop the batch; its error comes back in the outcome, per file. The list
   * is reloaded once at the end.
   */
  async function upload(
    files: File[],
    meta: { titleAbove: string; titleBelow: string; active: boolean },
    onProgress?: (done: number, total: number) => void,
  ): Promise<UploadOutcome[]> {
    const outcomes: UploadOutcome[] = [];
    for (const [i, file] of files.entries()) {
      const body = new FormData();
      body.append('file', file, file.name);
      // An empty title means "use the default", as in the upload form of v1;
      // only PATCH can store a deliberate blank.
      body.append('title_above', meta.titleAbove.trim());
      body.append('title_below', meta.titleBelow.trim());
      body.append('active', meta.active ? 'true' : 'false');
      try {
        await api.post<Poster>('/posters', body);
        outcomes.push({ name: file.name, ok: true, error: null });
      } catch (e) {
        outcomes.push({ name: file.name, ok: false, error: message(e) });
      }
      onProgress?.(i + 1, files.length);
    }
    await load();
    return outcomes;
  }

  /**
   * Moves one poster to a new index in the local list, for the live preview
   * while dragging. Local only: [`commitOrder`] sends it, and a failure goes
   * back to the server's order.
   */
  function previewMove(id: number, toIndex: number) {
    const list = posters.value;
    if (!list) return;
    const from = list.findIndex((p) => p.id === id);
    if (from < 0 || from === toIndex) return;
    const next = [...list];
    const [item] = next.splice(from, 1);
    next.splice(Math.max(0, Math.min(toIndex, next.length)), 0, item);
    posters.value = next;
  }

  /** Sorts the grid by `order`; a poster it doesn't name goes last. */
  function sortBy(order: number[]) {
    const place = new Map(order.map((id, i) => [id, i]));
    const at = (p: Poster) => place.get(p.id) ?? place.size;
    if (posters.value) posters.value = [...posters.value].sort((a, b) => at(a) - at(b));
  }

  /** Drops a preview that was never committed: back to the order being saved, or the server's. */
  function cancelOrder() {
    const order = pending ?? serverOrder;
    if (order) sortBy(order);
  }

  /** Counts a reorder as answered. True when it was the last of a batch that overlapped. */
  function settled(): boolean {
    inFlight -= 1;
    if (inFlight > 0) return false;
    const reload = overlapped;
    overlapped = false;
    return reload;
  }

  /** Sends the current local order to `POST /posters/reorder`. Throws on failure; the list then holds the server's order. */
  async function commitOrder() {
    const list = posters.value;
    if (!list || serverOrder === null) return;
    const ids = list.map((p) => p.id);
    if (ids.join(',') === (pending ?? serverOrder).join(',')) return;
    const n = ++sent;
    pending = ids;
    if (inFlight > 0) overlapped = true;
    inFlight += 1;
    try {
      await api.post('/posters/reorder', { ids });
      // A load in flight would answer with the old order.
      changed();
      // A newer reorder may have answered first: its order counts.
      if (n > saved) {
        saved = n;
        serverOrder = ids;
      }
      if (pending === ids) pending = null;
      // Overlapping reorders may land in any order: ask the server which one won.
      if (settled()) await load();
    } catch (e) {
      settled();
      // Restore before reloading: the reload can fail too.
      if (pending === ids) {
        pending = null;
        cancelOrder();
      }
      await load();
      throw e;
    }
  }

  /** Patches one poster and takes the row from the answer, so a null title and a blank one stay distinct. */
  async function patch(id: number, changes: PosterChanges): Promise<Poster> {
    const updated = await api.patch<Poster>(`/posters/${id}`, changes);
    changed();
    const list = posters.value;
    if (list) posters.value = list.map((p) => (p.id === id ? updated : p));
    return updated;
  }

  async function remove(id: number) {
    await api.delete(`/posters/${id}`);
    changed();
    const list = posters.value;
    if (list) posters.value = list.filter((p) => p.id !== id);
  }

  return { posters, error, load, upload, previewMove, cancelOrder, commitOrder, patch, remove };
});

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}