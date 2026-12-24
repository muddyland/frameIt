/**
 * Enrollment tokens for the frames page (#11): list, create, revoke.
 *
 * A token is shown exactly once, in the `POST` answer — the server keeps only
 * its hash — so the install command lives in that answer and not in the store.
 * `create` and `revoke` throw for the caller to word; `load` keeps its error
 * here, the way the frames store does, because the page shows it as a banner.
 */
import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { CreatedEnrollmentToken, EnrollmentToken } from '../api/types';

export const useEnrollmentStore = defineStore('enrollment', () => {
  /** Null until the first load; newest first, as the server lists them. */
  const tokens = ref<EnrollmentToken[] | null>(null);
  const error = ref<string | null>(null);

  async function load() {
    try {
      tokens.value = await api.get<EnrollmentToken[]>('/enrollment-tokens');
      error.value = null;
    } catch (e) {
      error.value = e instanceof ApiError ? e.message : String(e);
    }
  }

  /**
   * Creates a token, bound to `frameId` when given (re-enrolment: the frame
   * keeps its id and settings, only the agent is new), and puts its row at the
   * top of the list.
   */
  async function create(frameId?: number): Promise<CreatedEnrollmentToken> {
    const created = await api.post<CreatedEnrollmentToken>(
      '/enrollment-tokens',
      frameId === undefined ? {} : { frame_id: frameId },
    );
    if (tokens.value) {
      tokens.value = [created, ...tokens.value.filter((t) => t.id !== created.id)];
    }
    return created;
  }

  /** Revokes an unused token; the list loses it once the server has. */
  async function revoke(id: number): Promise<void> {
    await api.delete(`/enrollment-tokens/${id}`);
    if (tokens.value) {
      tokens.value = tokens.value.filter((t) => t.id !== id);
    }
  }

  return { tokens, error, load, create, revoke };
});