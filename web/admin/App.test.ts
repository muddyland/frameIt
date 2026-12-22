import { flushPromises, mount } from '@vue/test-utils';
import { createPinia } from 'pinia';
import { describe, expect, it, vi } from 'vitest';
import { createMemoryHistory } from 'vue-router';

import App from './App.vue';
import { createAdminRouter } from './router';

function healthy() {
  return vi.fn(async () =>
    new Response(JSON.stringify({ ok: true, api: 2, version: '2.0.0-dev+abc1234' }), {
      headers: { 'Content-Type': 'application/json' },
    }),
  );
}

async function mountAt(path: string) {
  const router = createAdminRouter(createMemoryHistory('/admin/'));
  await router.push(path);
  await router.isReady();
  const wrapper = mount(App, { global: { plugins: [createPinia(), router] } });
  await flushPromises();
  return wrapper;
}

describe('admin shell', () => {
  it('shows the server version from healthz', async () => {
    vi.stubGlobal('fetch', healthy());
    const wrapper = await mountAt('/');
    expect(wrapper.get('[data-test="version"]').text()).toBe('Server 2.0.0-dev+abc1234');
    vi.unstubAllGlobals();
  });

  it('says so when the server is unreachable', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('nope', { status: 502 })));
    const wrapper = await mountAt('/');
    expect(wrapper.get('[data-test="version"]').text()).toBe('Server unreachable');
    vi.unstubAllGlobals();
  });

  it('routes unknown paths to the not-found view', async () => {
    vi.stubGlobal('fetch', healthy());
    const wrapper = await mountAt('/no/such/page');
    expect(wrapper.text()).toContain('Not found');
    vi.unstubAllGlobals();
  });
});
