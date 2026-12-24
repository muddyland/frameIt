/**
 * Enrollment tokens for the frames page (#11): list, create, revoke.
 *
 * A token is shown exactly once, in the `POST` answer; the server keeps only
 * its hash. `create` hands that answer to the caller and keeps the row
 * *without* the token and the command, so neither outlives the dialog that
 * shows them. `create` and `revoke` throw for the caller to word; `load` keeps
 * its error here, because the page shows it as a banner.
 */
import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { CreatedEnrollmentToken, EnrollmentToken } from '../api/types';

const LOAD_TIMEOUT_MS = 15_000;

export const useEnrollmentStore = defineStore('enrollment', () => {
  /** Null until the first answer; newest first, as the server lists them. */
  const tokens = ref<EnrollmentToken[] | null>(null);
  /** The last load failed; `tokens` is the last good answer. */
  const error = ref<string | null>(null);

  /** Loads are numbered as they start; an older answer never replaces a newer one. */
  let seq = 0;
  let applied = 0;
  /** Counts creates and revokes, so a load can tell that one happened while it ran. */
  let changes = 0;

  async function load(): Promise<void> {
    const n = ++seq;
    const before = changes;
    let list: EnrollmentToken[] | null = null;
    let failed: string | null = null;
    try {
      list = await api.get<EnrollmentToken[]>('/enrollment-tokens', { timeoutMs: LOAD_TIMEOUT_MS });
    } catch (e) {
      failed = e instanceof ApiError ? e.message : String(e);
    }
    if (n < applied) return;
    // The answer may predate the change, and would bring a revoked token back.
    if (before !== changes) return load();
    applied = n;
    if (list) tokens.value = list;
    error.value = failed;
  }

  /**
   * Creates a token, bound to `frameId` when given: that frame then keeps its
   * id and settings, and only its agent is new.
   */
  async function create(frameId: number | null): Promise<CreatedEnrollmentToken> {
    const created = await api.post<CreatedEnrollmentToken>(
      '/enrollment-tokens',
      frameId === null ? {} : { frame_id: frameId },
    );
    changes += 1;
    const { id, created_at, expires_at, used_at, frame_id } = created;
    const row: EnrollmentToken = { id, created_at, expires_at, used_at, frame_id };
    // A load that landed while the POST was in flight can already hold the
    // row; prepending again would list the token twice (#49).
    tokens.value = [row, ...(tokens.value ?? []).filter((t) => t.id !== id)];
    return created;
  }

  /** Revokes an unused token; the list loses it once the server has. */
  async function revoke(id: number): Promise<void> {
    await api.delete(`/enrollment-tokens/${id}`);
    changes += 1;
    tokens.value = tokens.value?.filter((t) => t.id !== id) ?? null;
  }

  return { tokens, error, load, create, revoke };
});
