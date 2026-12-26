import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Trailer, TrailerCacheStatus } from '../api/types';
import { json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';
import { TRAILER_POLL_MS } from '../stores/trailers';

function trailer(over: Partial<Trailer> = {}): Trailer {
  return {
    id: 1,
    youtube_id: 'dQw4w9WgXcQ',
    title: 'Dune',
    active: true,
    created_at: '2026-12-01T10:00:00Z',
    cache_status: 'ready',
    cached_url: '/videos/dQw4w9WgXcQ.mp4',
    thumb_url: '/videos/dQw4w9WgXcQ.jpg',
    download_attempts: 1,
    last_error: null,
    ...over,
  };
}

const TRAILERS: Trailer[] = [
  trailer(),
  trailer({
    id: 2,
    youtube_id: 'other00000',
    title: 'Alien',
    cache_status: 'error',
    cached_url: null,
    thumb_url: 'https://i.ytimg.com/vi/other00000/mqdefault.jpg',
    download_attempts: 3,
    last_error: 'yt-dlp exited with 1',
    active: false,
  }),
];

let wrapper: VueWrapper;

async function open(over: Record<string, Handler> = {}, trailers: Trailer[] = TRAILERS) {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /trailers': () => json(trailers),
    ...over,
  });
  wrapper = (await mountApp('/trailers')).wrapper;
  return calls;
}

const texts = (selector: string) => wrapper.findAll(selector).map((e) => e.text());

/** A field's full text, its error note included: the note sits beside the input. */
function fieldText(selector: string): string {
  return wrapper.get(selector).element.parentElement?.textContent ?? '';
}

const row = (i: number) => wrapper.findAll('[data-test="trailer-row"]')[i];
const titleInput = () => wrapper.get('[data-test="edit-title"]').element as HTMLInputElement;

async function openEdit(i: number) {
  await row(i).get('[data-test="edit"]').trigger('click');
  await flushPromises();
}

/** Escape as the browser sends it: to whatever has the focus, `<body>` included. */
async function pressEscape() {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  await flushPromises();
}

/** A `PATCH /trailers/1` that answers only when told to. */
function heldPatch() {
  let release!: (r: Response) => void;
  const gate = new Promise<Response>((resolve) => (release = resolve));
  return {
    handlers: { 'PATCH /trailers/1': () => gate },
    async answer(title: string) {
      release(json(trailer({ title })));
      await flushPromises();
    },
    async fail() {
      release(json({ detail: 'boom' }, 500));
      await flushPromises();
    },
  };
}

/**
 * Loses the focus to `<body>`, as a browser does when the busy Save button is
 * disabled. happy-dom leaves it where it was.
 */
function dropFocus() {
  (document.activeElement as HTMLElement).blur();
  expect(document.activeElement).toBe(document.body);
}

beforeEach(() => {
  resetClient();
});
afterEach(() => {
  wrapper?.unmount();
  vi.unstubAllGlobals();
});

describe('trailers page', () => {
  it('shows the library with the cache state, attempts and the last error', async () => {
    await open();
    expect(wrapper.findAll('[data-test="trailer-row"]')).toHaveLength(2);
    expect(texts('[data-test="trailer-row"] [data-test="cache-badge"]')).toEqual([
      'Cached',
      'Cache error',
    ]);
    expect(texts('[data-test="trailer-row"] [data-test="active-badge"]')).toEqual([
      'Active',
      'Inactive',
    ]);
    // The retried download says how often it tried and why it failed; a
    // trailer that cached on the first try shows no attempt line.
    expect(wrapper.get('[data-test="trailer-row"]:first-child [data-test="attempts"]').text()).toBe('1 attempt');
    expect(wrapper.find('[data-test="trailer-row"]:first-child [data-test="last-error"]').exists()).toBe(false);
    expect(wrapper.get('[data-test="trailer-row"]:last-child [data-test="attempts"]').text()).toBe('3 attempts');
    expect(wrapper.get('[data-test="trailer-row"]:last-child [data-test="last-error"]').text()).toBe(
      'last error: yt-dlp exited with 1',
    );
    // The thumbnail links to the video, not to the cache file.
    expect(wrapper.get('[data-test="video-link"]').attributes('href')).toBe('https://youtu.be/dQw4w9WgXcQ');
  });

  it('counts a null cache status as pending', async () => {
    await open({}, [trailer({ cache_status: null, cached_url: null, download_attempts: 0 })]);
    expect(wrapper.get('[data-test="cache-badge"]').text()).toBe('Pending');
    // Nothing has run yet, so there is no attempt line to show.
    expect(wrapper.find('[data-test="attempts"]').exists()).toBe(false);
    expect(wrapper.find('[data-test="last-error"]').exists()).toBe(false);
  });

  it('shows every download state the server can report', async () => {
    const statuses: Array<TrailerCacheStatus | null> = ['pending', 'downloading', 'ready', 'error', null];
    const expected = ['Pending', 'Downloading', 'Cached', 'Cache error', 'Pending'];
    await open(
      {},
      statuses.map((cache_status, i) =>
        trailer({ id: i + 1, youtube_id: `id${i}`, title: `T${i}`, cache_status }),
      ),
    );
    expect(texts('[data-test="cache-badge"]')).toEqual(expected);
  });

  it('adds a trailer and says when the video was already there', async () => {
    let current: Trailer[] = [trailer()];
    const calls = serve({
      'GET /auth/session': () => json(SIGNED_IN),
      'GET /trailers': () => json(current),
      'POST /trailers': () => {
        const existing = current.find((t) => t.youtube_id === 'newvideo1');
        if (existing) return json(existing);
        const added = trailer({ id: 9, youtube_id: 'newvideo1', title: 'New', cache_status: 'pending', cached_url: null, download_attempts: 0 });
        current = [...current, added];
        return json(added, 201);
      },
    });
    wrapper = (await mountApp('/trailers')).wrapper;

    await wrapper.get('[data-test="url-input"]').setValue('https://youtu.be/newvideo1');
    await wrapper.get('[data-test="title-input"]').setValue('New');
    await wrapper.get('[data-test="add"]').trigger('click');
    await flushPromises();
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({
      url_or_id: 'https://youtu.be/newvideo1',
      title: 'New',
    });
    expect(wrapper.get('[data-test="toast"]').text()).toContain('Trailer added — the download is queued');
    expect((wrapper.get('[data-test="url-input"]').element as HTMLInputElement).value).toBe('');

    // The same video again: the answer is the existing row, and the page says so.
    await wrapper.get('[data-test="url-input"]').setValue('newvideo1');
    await wrapper.get('[data-test="title-input"]').setValue('New');
    await wrapper.get('[data-test="add"]').trigger('click');
    await flushPromises();
    expect(texts('[data-test="toast"]').at(-1)).toBe('That video is already in the library.');
  });

  it('refuses an empty title or URL without sending anything', async () => {
    const calls = await open();
    await wrapper.get('[data-test="add"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'POST')).toBe(false);
    expect(fieldText('[data-test="url-input"]')).toContain('Paste a YouTube URL');

    await wrapper.get('[data-test="url-input"]').setValue('https://youtu.be/dQw4w9WgXcQ');
    await wrapper.get('[data-test="add"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'POST')).toBe(false);
    expect(fieldText('[data-test="title-input"]')).toContain('Give the trailer a title');
  });

  it('clears the cache and says the download is queued again', async () => {
    const calls = await open({
      'DELETE /trailers/1/cache': () =>
        json(trailer({ cache_status: null, cached_url: null, download_attempts: 0, last_error: null })),
    });
    const button = wrapper.get('[data-test="trailer-row"]:first-child [data-test="clear-cache"]');
    // The button says what it does: clearing also queues a new download.
    expect(button.text()).toContain('re-download');
    await button.trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/trailers/1/cache')).toBe(true);
    expect(wrapper.get('[data-test="toast"]').text()).toContain('Cache cleared — re-downloading');
    expect(wrapper.get('[data-test="trailer-row"]:first-child [data-test="cache-badge"]').text()).toBe('Pending');
  });

  it('removes a trailer after confirming, and keeps it when cancelled', async () => {
    const calls = await open({
      'DELETE /trailers/1': () => new Response(null, { status: 204 }),
    });
    await wrapper.get('[data-test="trailer-row"]:first-child [data-test="delete"]').trigger('click');
    await flushPromises();
    const cancel = wrapper.findAll('dialog button').find((b) => b.text() === 'Cancel');
    await cancel?.trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/trailers/1')).toBe(false);
    expect(wrapper.findAll('[data-test="trailer-row"]')).toHaveLength(2);

    await wrapper.get('[data-test="trailer-row"]:first-child [data-test="delete"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="confirm"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/trailers/1')).toBe(true);
    expect(wrapper.findAll('[data-test="trailer-row"]')).toHaveLength(1);
  });

  it('toggles active, and keeps the server’s value when the patch fails', async () => {
    const calls = await open({ 'PATCH /trailers/1': () => json({ detail: 'boom' }, 500) });
    const toggle = wrapper.get('[data-test="trailer-row"]:first-child [data-test="active-toggle"] input');
    expect((toggle.element as HTMLInputElement).checked).toBe(true);
    await toggle.setValue(false);
    await flushPromises();
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({ active: false });
    expect((wrapper.get('[data-test="trailer-row"]:first-child [data-test="active-toggle"] input').element as HTMLInputElement).checked).toBe(true);
    expect(wrapper.get('[data-test="toast"]').text()).toContain('boom');
  });

  it('edits a title inline and saves the trimmed text', async () => {
    let current: Trailer[] = [trailer()];
    const calls = serve({
      'GET /auth/session': () => json(SIGNED_IN),
      'GET /trailers': () => json(current),
      'PATCH /trailers/1': (call) => {
        const updated = { ...current[0], ...(call.body as Partial<Trailer>) };
        current = [updated];
        return json(updated);
      },
    });
    wrapper = (await mountApp('/trailers')).wrapper;
    await wrapper.get('[data-test="trailer-row"]:first-child [data-test="edit"]').trigger('click');
    await flushPromises();
    // The form opens with the row's current title.
    expect((wrapper.get('[data-test="edit-title"]').element as HTMLInputElement).value).toBe('Dune');
    await wrapper.get('[data-test="edit-title"]').setValue('  Dune Part Two  ');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    // Exactly the trimmed title goes to the server, and the row shows it.
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({ title: 'Dune Part Two' });
    expect(wrapper.get('[data-test="trailer-row"]:first-child [data-test="trailer-title"]').text()).toBe('Dune Part Two');
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
  });

  it('refuses an empty title on save without sending anything', async () => {
    const calls = await open();
    await wrapper.get('[data-test="trailer-row"]:first-child [data-test="edit"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="edit-title"]').setValue('   ');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    expect(fieldText('[data-test="edit-title"]')).toContain('Give the trailer a title');
    // The form stays open with what was typed, nothing lost.
    expect((wrapper.get('[data-test="edit-title"]').element as HTMLInputElement).value).toBe('   ');
  });

  it('keeps the edit form and its text when the save fails', async () => {
    await open({ 'PATCH /trailers/1': () => json({ detail: 'boom' }, 500) });
    await wrapper.get('[data-test="trailer-row"]:first-child [data-test="edit"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="edit-title"]').setValue('Dune Part Two');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect((wrapper.get('[data-test="edit-title"]').element as HTMLInputElement).value).toBe('Dune Part Two');
    expect(wrapper.get('[data-test="toast"]').text()).toContain('boom');
    // The failed patch left the store alone: closing the form shows the old title.
    await wrapper.get('[data-test="edit-form"] button').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(wrapper.get('[data-test="trailer-row"]:first-child [data-test="trailer-title"]').text()).toBe('Dune');
  });

  it('focuses the title when the form opens, and Escape closes it again', async () => {
    const calls = await open();
    await openEdit(1);
    expect(document.activeElement).toBe(titleInput());
    await pressEscape();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    expect(document.activeElement).toBe(row(1).get('[data-test="edit"]').element);
  });

  it('gives the focus back to the Edit button after Cancel and after a save', async () => {
    await open({ 'PATCH /trailers/2': () => json({ ...TRAILERS[1], title: 'Aliens' }) });
    await openEdit(1);
    await wrapper.get('[data-test="edit-form"] button').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(row(1).get('[data-test="edit"]').element);

    await openEdit(1);
    await wrapper.get('[data-test="edit-title"]').setValue('Aliens');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(row(1).get('[data-test="edit"]').element);
  });

  it('leaves the focus alone when a save lands while the user is elsewhere', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    const filter = wrapper.get('[data-test="filter"]').element as HTMLInputElement;
    filter.focus();
    await patch.answer('Dune');
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(filter);
  });

  it('puts the focus back in the form when a save fails', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    dropFocus();
    await patch.fail();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect(document.activeElement).toBe(titleInput());
    await pressEscape();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
  });

  it('focuses the Edit button after a save that dropped the focus', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    dropFocus();
    await patch.answer('Dune');
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(row(0).get('[data-test="edit"]').element);
  });

  it('leaves the focus alone when a save fails while the user is elsewhere', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    const filter = wrapper.get('[data-test="filter"]').element as HTMLInputElement;
    filter.focus();
    await patch.fail();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect(document.activeElement).toBe(filter);
  });

  it('keeps a form that was reopened on the same row when the first save lands late', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-title"]').setValue('First');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await wrapper.get('[data-test="edit-form"] button').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    await openEdit(0);
    await wrapper.get('[data-test="edit-title"]').setValue('Second');
    await patch.answer('First');
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect(titleInput().value).toBe('Second');
    expect(document.activeElement).toBe(titleInput());
  });

  it('sends one PATCH when the form is submitted twice', async () => {
    const patch = heldPatch();
    const calls = await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-title"]').setValue('Dune Part Two');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await patch.answer('Dune Part Two');
    expect(calls.filter((c) => c.method === 'PATCH')).toHaveLength(1);
  });

  it('keeps the second form open when the first save lands late', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-title"]').setValue('First');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await openEdit(1);
    await wrapper.get('[data-test="edit-title"]').setValue('Second');
    await patch.answer('First');
    expect(row(1).find('[data-test="edit-form"]').exists()).toBe(true);
    expect(titleInput().value).toBe('Second');
    expect(row(0).get('[data-test="trailer-title"]').text()).toBe('First');
  });

  it('refreshes by itself while a download is pending', async () => {
    // Real timers here: the store's poll interval is five seconds, and the
    // store test (fake timers) already covers the timing precisely. This one
    // proves the page wires start() up at all.
    const current: Trailer[] = [trailer({ cache_status: 'pending' })];
    const calls = serve({
      'GET /auth/session': () => json(SIGNED_IN),
      'GET /trailers': () => json(current),
    });
    wrapper = (await mountApp('/trailers')).wrapper;
    // The mount loaded the list once.
    expect(calls.filter((c) => c.path === '/trailers')).toHaveLength(1);

    await new Promise((resolve) => setTimeout(resolve, TRAILER_POLL_MS + 300));
    // The mount loaded once; the poll has ticked at least once since.
    const loads = calls.filter((c) => c.method === 'GET' && c.path === '/trailers');
    expect(loads.length).toBeGreaterThanOrEqual(2);
  }, 15_000);
});

describe('trailer preview', () => {
  it('plays the cached video, and removes it when the dialog closes', async () => {
    await open();
    await row(0).get('[data-test="play"]').trigger('click');
    const dialog = wrapper.get('[data-test="preview-dialog"]');
    expect((dialog.element as HTMLDialogElement).open).toBe(true);
    const video = dialog.get('[data-test="preview-video"]');
    expect(video.attributes('src')).toBe('/videos/dQw4w9WgXcQ.mp4');
    expect(video.attributes()).toHaveProperty('controls');
    await dialog.get('[aria-label="Close"]').trigger('click');
    expect(wrapper.find('[data-test="preview-video"]').exists()).toBe(false);
  });

  it('links to YouTube while the video is not cached', async () => {
    await open();
    await row(1).get('[data-test="play"]').trigger('click');
    expect(wrapper.find('[data-test="preview-video"]').exists()).toBe(false);
    const note = wrapper.get('[data-test="preview-uncached"]');
    expect(note.get('a').attributes('href')).toBe('https://youtu.be/other00000');
  });
});
