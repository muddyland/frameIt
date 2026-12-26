/** Test helpers: a scripted `/api`, and the whole app mounted against it. */
import { flushPromises, mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { vi } from 'vitest';
import { createMemoryHistory } from 'vue-router';

import { api } from './api/client';
import type { Frame, Session } from './api/types';
import App from './App.vue';
import { createAdminRouter } from './router';

export interface Call {
  method: string;
  path: string;
  headers: Record<string, string>;
  body: unknown;
}

export type Handler = (call: Call) => Response | Promise<Response>;

export function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json', ...headers },
  });
}

export const csrfRejected = () => json({ detail: 'CSRF token missing or invalid' }, 403);

export const SIGNED_OUT: Session = { setup_required: false, user: null, csrf: null, sso: null };
export const SIGNED_IN: Session = {
  setup_required: false,
  user: { id: 1, username: 'muddy', sso: false },
  csrf: 'token-1',
  sso: null,
};
export const FIRST_RUN: Session = { setup_required: true, user: null, csrf: null, sso: null };

export function frame(over: Partial<Frame> = {}): Frame {
  return {
    id: 1,
    name: 'Hallway',
    last_seen: null,
    rotation: 0,
    interval_seconds: 300,
    content_mode: 'pool',
    pinned_type: null,
    pinned_id: null,
    show_now_playing: false,
    agent: null,
    preview: null,
    ...over,
  };
}

/**
 * Replaces `fetch`. Keys are "GET /auth/session"; anything not listed is a
 * 404. Returns the calls, growing as they are made.
 */
export function serve(handlers: Record<string, Handler>): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const call: Call = {
      method: init.method ?? 'GET',
      path: url.replace(/^\/api/, ''),
      headers: { ...(init.headers as Record<string, string>) },
      body: typeof init.body === 'string' ? JSON.parse(init.body) : init.body,
    };
    calls.push(call);
    init.signal?.throwIfAborted();
    const handler = handlers[`${call.method} ${call.path}`];
    return handler ? handler(call) : json({ detail: 'not found' }, 404);
  });
  return calls;
}

export function resetClient() {
  api.csrf = null;
  api.onUnauthorized = () => {};
}

/** The app at `path` (relative to /admin/), attached to the document so forms and dialogs work. */
export async function mountApp(path: string) {
  const pinia = createPinia();
  setActivePinia(pinia);
  // Installing the router opens the history's location, as it does in a browser.
  const history = createMemoryHistory('/admin/');
  history.replace(path);
  const router = createAdminRouter(history);
  const wrapper = mount(App, { global: { plugins: [pinia, router] }, attachTo: document.body });
  await router.isReady();
  await flushPromises();
  return { wrapper, router };
}
