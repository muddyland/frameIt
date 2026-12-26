import { defineStore } from 'pinia';
import { ref } from 'vue';

import { api, ApiError } from '../api/client';
import type { SignedIn, SsoButton, User } from '../api/types';

/** Who is signed in. The router's guards decide from this; the server decides for real. */
export const useSessionStore = defineStore('session', () => {
  /** False until the server has answered once. Until then nothing below is known. */
  const loaded = ref(false);
  const loadError = ref<string | null>(null);
  const setupRequired = ref(false);
  const user = ref<User | null>(null);
  /** The sign-in provider's button, while single sign-on is on. */
  const sso = ref<SsoButton | null>(null);

  async function load() {
    try {
      const session = await api.loadSession();
      setupRequired.value = session.setup_required;
      user.value = session.user;
      sso.value = session.sso;
      loaded.value = true;
      loadError.value = null;
    } catch (e) {
      loadError.value = e instanceof Error ? e.message : String(e);
    }
  }

  function signedIn(answer: SignedIn) {
    api.csrf = answer.csrf;
    user.value = answer.user;
    setupRequired.value = false;
  }

  /** Forgets the session here. Doesn't touch the cookie: see [`logout`]. */
  function expire() {
    api.csrf = null;
    user.value = null;
  }

  async function login(username: string, password: string) {
    signedIn(await api.post<SignedIn>('/auth/login', { username, password }, { signIn: true }));
  }

  async function setup(username: string, password: string, confirm: string) {
    try {
      signedIn(await api.post<SignedIn>('/auth/setup', { username, password, confirm }));
    } catch (e) {
      // Someone else finished setup first; the guards should know.
      if (e instanceof ApiError && e.status === 409) setupRequired.value = false;
      throw e;
    }
  }

  /**
   * Only the server can clear the HttpOnly cookie, so a failed request throws
   * and leaves the user signed in rather than showing a login page over a
   * session that still works. A 401 means it was already gone.
   */
  async function logout() {
    try {
      await api.post('/auth/logout');
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 401)) throw e;
    }
    expire();
  }

  /** Ends every other session; this one continues on a new cookie and token. */
  async function changePassword(current: string, next: string) {
    signedIn(await api.replaceSession<SignedIn>('/auth/password', { current, new: next }));
  }

  return {
    loaded,
    loadError,
    setupRequired,
    user,
    sso,
    load,
    expire,
    login,
    setup,
    logout,
    changePassword,
  };
});
