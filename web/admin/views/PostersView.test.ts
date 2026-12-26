import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Poster } from '../api/types';
import { json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';

function poster(over: Partial<Poster> = {}): Poster {
  return {
    id: 1,
    filename: 'abc123.jpg',
    url: '/images/abc123.jpg',
    title_above: null,
    title_below: null,
    sort_order: 0,
    active: true,
    created_at: '2026-12-01T10:00:00Z',
    ...over,
  };
}

// One of each banner state, so the grid has to keep null and "" apart.
const POSTERS: Poster[] = [
  poster({ id: 1, filename: 'dune.jpg', url: '/images/dune.jpg', title_above: 'Dune' }),
  poster({ id: 2, filename: 'blank.jpg', url: '/images/blank.jpg', title_above: '', title_below: '', sort_order: 1 }),
  poster({ id: 3, filename: 'default.jpg', url: '/images/default.jpg', sort_order: 2, active: false }),
];

let wrapper: VueWrapper;

async function open(over: Record<string, Handler> = {}, posters: Poster[] = POSTERS) {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /posters': () => json(posters),
    ...over,
  });
  wrapper = (await mountApp('/posters')).wrapper;
  return calls;
}

const texts = (selector: string) => wrapper.findAll(selector).map((e) => e.text());

const card = (i: number) => wrapper.findAll('[data-test="poster-card"]')[i];
const input = (selector: string) => wrapper.get(selector).element as HTMLInputElement;

async function openEdit(i: number) {
  await card(i).get('[data-test="edit"]').trigger('click');
  await flushPromises();
}

/** Escape as the browser sends it: to whatever has the focus, `<body>` included. */
async function pressEscape() {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  await flushPromises();
}

/** A `PATCH /posters/1` that answers only when told to. */
function heldPatch() {
  let release!: (r: Response) => void;
  const gate = new Promise<Response>((resolve) => (release = resolve));
  return {
    handlers: { 'PATCH /posters/1': () => gate },
    async answer(title_above: string) {
      release(json({ ...POSTERS[0], title_above }));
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

describe('posters page', () => {
  it('shows the library, keeping the default and the blank banner apart', async () => {
    await open();
    expect(wrapper.findAll('[data-test="poster-card"]')).toHaveLength(3);
    // null reads as "follows the settings", "" is a blank on purpose; both
    // must be visible, or an admin cannot tell them apart.
    expect(texts('[data-test="poster-card"] [data-test="title-above"]')).toEqual([
      'Dune',
      '(blank)',
      '↩ default',
    ]);
    expect(texts('[data-test="poster-card"] [data-test="title-below"]')).toEqual([
      '↩ default',
      '(blank)',
      '↩ default',
    ]);
    expect(texts('[data-test="poster-card"] [data-test="active-badge"]')).toEqual([
      'Active',
      'Active',
      'Inactive',
    ]);
  });

  it('shows the load failure and retries', async () => {
    let fail = true;
    const calls = serve({
      'GET /auth/session': () => json(SIGNED_IN),
      'GET /posters': () => (fail ? json({ detail: 'boom' }, 500) : json(POSTERS)),
    });
    wrapper = (await mountApp('/posters')).wrapper;
    expect(wrapper.get('[data-test="load-error"]').text()).toContain('boom');
    fail = false;
    await wrapper.get('[data-test="load-error"] button').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="load-error"]').exists()).toBe(false);
    expect(wrapper.findAll('[data-test="poster-card"]')).toHaveLength(3);
    expect(calls.filter((c) => c.path === '/posters')).toHaveLength(2);
  });

  it('edits the banner text, sending null for the default and "" for the blank', async () => {
    // The answer echoes the request, as the server's PATCH does, so the
    // reopened dialog shows what was just stored.
    const calls = await open({
      'PATCH /posters/2': (call) => json({ ...POSTERS[1], ...(call.body as object) }),
    });

    // The deliberately blank poster: the toggle is off and the field is empty.
    const blankCard = wrapper.findAll('[data-test="poster-card"]')[1];
    await blankCard.get('[data-test="edit"]').trigger('click');
    await flushPromises();
    const aboveToggle = wrapper.get('[data-test="edit-above-default"] input');
    expect((aboveToggle.element as HTMLInputElement).checked).toBe(false);
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).value).toBe('');
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).disabled).toBe(false);

    // Saving it untouched keeps the blank: "" goes out, not null and not absent.
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({
      title_above: '',
      title_below: '',
    });

    // Reopen it and check "use the default": the text turns into null.
    await blankCard.get('[data-test="edit"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="edit-above-default"] input').setValue(true);
    await flushPromises();
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).disabled).toBe(true);
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    const patches = calls.filter((c) => c.method === 'PATCH');
    expect(patches[1]?.body).toEqual({ title_above: null, title_below: '' });
  });

  it('types a replacement title when the default box is unchecked', async () => {
    const calls = await open({
      'PATCH /posters/3': () => json(poster({ id: 3, filename: 'default.jpg', url: '/images/default.jpg', title_above: 'Now Playing', sort_order: 2, active: false })),
    });
    const card = wrapper.findAll('[data-test="poster-card"]')[2];
    await card.get('[data-test="edit"]').trigger('click');
    await flushPromises();
    // Poster 3 follows the default: the toggle starts on, the field disabled.
    expect((wrapper.get('[data-test="edit-above-default"] input').element as HTMLInputElement).checked).toBe(true);
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).disabled).toBe(true);
    await wrapper.get('[data-test="edit-above-default"] input').setValue(false);
    await wrapper.get('[data-test="edit-above"]').setValue('  Now Playing  ');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    // Sent trimmed, as the server stores it.
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({
      title_above: 'Now Playing',
      title_below: null,
    });
  });

  it('toggles active, and keeps the server’s value when the patch fails', async () => {
    const calls = await open({ 'PATCH /posters/1': () => json({ detail: 'boom' }, 500) });
    const toggle = wrapper.get('[data-test="poster-card"] [data-test="active-toggle"] input');
    expect((toggle.element as HTMLInputElement).checked).toBe(true);
    await toggle.setValue(false);
    await flushPromises();
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({ active: false });
    // The failed patch leaves the switch on the server's value, with a toast.
    expect((wrapper.get('[data-test="poster-card"] [data-test="active-toggle"] input').element as HTMLInputElement).checked).toBe(true);
    expect(wrapper.get('[data-test="toast"]').text()).toContain('boom');
  });

  it('deletes after confirming, and keeps the poster when cancelled', async () => {
    const calls = await open({
      'DELETE /posters/1': () => new Response(null, { status: 204 }),
    });
    const card = wrapper.get('[data-test="poster-card"]');
    await card.get('[data-test="delete"]').trigger('click');
    await flushPromises();
    const cancel = wrapper.findAll('dialog button').find((b) => b.text() === 'Cancel');
    await cancel?.trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);
    expect(wrapper.findAll('[data-test="poster-card"]')).toHaveLength(3);

    await wrapper.get('[data-test="poster-card"] [data-test="delete"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="confirm"]').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/posters/1')).toBe(true);
    expect(wrapper.findAll('[data-test="poster-card"]')).toHaveLength(2);
  });

  it('uploads the chosen files one request each, with progress and per-file errors', async () => {
    let release!: (r: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    let n = 0;
    const calls = await open({
      'POST /posters': () => {
        n += 1;
        return n === 1
          ? gate
          : Promise.resolve(json({ detail: 'that file is not a valid JPEG, PNG, WebP or GIF image' }, 400));
      },
    });
    const file = (name: string) => new File(['x'], name, { type: 'image/jpeg' });
    const input = wrapper.get('[data-test="file-input"]');
    Object.defineProperty(input.element, 'files', {
      value: [file('a.jpg'), file('b.txt')],
      configurable: true,
    });
    await input.trigger('change');
    await flushPromises();
    expect((wrapper.get('[data-test="upload"]').element as HTMLButtonElement).disabled).toBe(false);

    await wrapper.get('[data-test="upload"]').trigger('click');
    await flushPromises();
    // The first file is still in flight: the count of files done shows.
    expect(wrapper.get('[data-test="upload-progress"]').text()).toBe('Uploading 0 of 2…');

    release(json(poster({ id: 4 }), 201));
    await flushPromises();
    expect(calls.filter((c) => c.method === 'POST' && c.path === '/posters')).toHaveLength(2);
    // The refused file is named; the batch went on with it.
    expect(wrapper.get('[data-test="upload-errors"]').text()).toContain(
      'b.txt: that file is not a valid JPEG, PNG, WebP or GIF image',
    );
    expect(wrapper.get('[data-test="toast"]').text()).toContain('1 uploaded, 1 failed');
  });

  it('clears the upload form once every file went through', async () => {
    const calls = await open({
      'POST /posters': () => json(poster({ id: 4 }), 201),
    });
    const input = wrapper.get('[data-test="file-input"]');
    Object.defineProperty(input.element, 'files', {
      value: [new File(['x'], 'a.jpg', { type: 'image/jpeg' })],
      configurable: true,
    });
    await input.trigger('change');
    await wrapper.get('[data-test="upload"]').trigger('click');
    await flushPromises();
    expect(calls.filter((c) => c.method === 'POST')).toHaveLength(1);
    expect(wrapper.get('[data-test="toast"]').text()).toContain('1 poster uploaded');
    expect((wrapper.get('[data-test="upload-title-above"]').element as HTMLInputElement).value).toBe('');
    // Nothing is selected any more, so a second upload cannot repeat the batch.
    expect((wrapper.get('[data-test="upload"]').element as HTMLButtonElement).disabled).toBe(true);
  });

  it('saves the order a drag ends on', async () => {
    const calls = await open({ 'POST /posters/reorder': () => json({ ok: true }) });
    const cards = () => wrapper.findAll('[data-test="poster-card"]');
    const order = () => texts('[data-test="poster-card"] [data-test="title-above"]');
    await cards()[0].trigger('dragstart');
    await cards()[2].trigger('dragover');
    expect(order()).toEqual(['(blank)', '↩ default', 'Dune']);
    await cards()[2].trigger('dragend');
    await flushPromises();
    expect(calls.find((c) => c.path === '/posters/reorder')?.body).toEqual({ ids: [2, 3, 1] });
  });

  it('puts the order back when the drag is cancelled', async () => {
    const calls = await open();
    const cards = () => wrapper.findAll('[data-test="poster-card"]');
    const order = () => texts('[data-test="poster-card"] [data-test="title-above"]');
    await cards()[0].trigger('dragstart');
    await cards()[2].trigger('dragover');
    await cards()[2].trigger('dragend', { dataTransfer: { dropEffect: 'none' } });
    await flushPromises();
    expect(order()).toEqual(['Dune', '(blank)', '↩ default']);
    expect(calls.some((c) => c.path === '/posters/reorder')).toBe(false);
  });

  it('keeps the edit form and its text when saving fails', async () => {
    await open({ 'PATCH /posters/1': () => json({ detail: 'boom' }, 500) });
    await wrapper.get('[data-test="edit"]').trigger('click');
    await wrapper.get('[data-test="edit-above"]').setValue('Typed text');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).value).toBe('Typed text');
    expect(wrapper.get('[data-test="poster-card"]').attributes('draggable')).toBe('false');
  });

  it('drags only while the grid is unfiltered', async () => {
    await open();
    expect(wrapper.get('[data-test="poster-card"]').attributes('draggable')).toBe('true');
    await wrapper.get('[data-test="filter"]').setValue('dune');
    expect(wrapper.get('[data-test="poster-card"]').attributes('draggable')).toBe('false');
    expect(wrapper.get('[data-test="drag-note"]').text()).toContain('Clear the filter');
  });

  it('sends no reorder when a filtered grid is dragged', async () => {
    const calls = await open({ 'POST /posters/reorder': () => json({ ok: true }) });
    // "u" matches the Dune and the default poster, so the filtered grid has
    // two cards to drag between.
    await wrapper.get('[data-test="filter"]').setValue('u');
    expect(wrapper.get('[data-test="drag-note"]').text()).toContain('Clear the filter');
    const cards = wrapper.findAll('[data-test="poster-card"]');
    expect(cards).toHaveLength(2);
    // The browser makes the card's image draggable, and its dragstart bubbles
    // to the card; the page says reordering is off while filtered, so nothing
    // may be sent.
    await cards[1].get('img').trigger('dragstart');
    await cards[0].trigger('dragover');
    await cards[0].trigger('dragend');
    await flushPromises();
    expect(calls.some((c) => c.path === '/posters/reorder')).toBe(false);
    expect(texts('[data-test="poster-card"] [data-test="title-above"]')).toEqual([
      'Dune',
      '↩ default',
    ]);
  });

  it('sends no reorder when a card is dragged while the edit form is open', async () => {
    const calls = await open({ 'POST /posters/reorder': () => json({ ok: true }) });
    await wrapper.get('[data-test="edit"]').trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    const cards = wrapper.findAll('[data-test="poster-card"]');
    await cards[1].get('img').trigger('dragstart');
    await cards[0].trigger('dragover');
    await cards[0].trigger('dragend');
    await flushPromises();
    expect(calls.some((c) => c.path === '/posters/reorder')).toBe(false);
    // The open form and its card are untouched: the form is still the first
    // card's, and the other cards keep their place.
    const after = wrapper.findAll('[data-test="poster-card"]');
    expect(after[0].find('[data-test="edit-form"]').exists()).toBe(true);
    expect(texts('[data-test="poster-card"] [data-test="title-above"]')).toEqual([
      '(blank)',
      '↩ default',
    ]);
  });

  it.each([
    // The third poster follows the default, so its "Text above" is disabled
    // and the first input that can be used is the switch that enables it.
    ['the text', 0, '[data-test="edit-above"]'],
    ['the default switch when the text is disabled', 2, '[data-test="edit-above-default"] input'],
  ])('focuses %s when the form opens, and Escape closes it again', async (_, i, expected) => {
    const calls = await open();
    await openEdit(i);
    expect(document.activeElement).toBe(input(expected));
    await pressEscape();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(calls.some((c) => c.method === 'PATCH')).toBe(false);
    expect(document.activeElement).toBe(card(i).get('[data-test="edit"]').element);
  });

  it('gives the focus back to the Edit button after Cancel and after a save', async () => {
    await open({ 'PATCH /posters/2': () => json(POSTERS[1]) });
    const cancel = () => wrapper.findAll('[data-test="edit-form"] button').find((b) => b.text() === 'Cancel');
    await openEdit(1);
    await cancel()?.trigger('click');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(card(1).get('[data-test="edit"]').element);

    await openEdit(1);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await flushPromises();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    expect(document.activeElement).toBe(card(1).get('[data-test="edit"]').element);
  });

  it('puts the focus back in the form when a save fails', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    dropFocus();
    await patch.fail();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect(document.activeElement).toBe(input('[data-test="edit-above"]'));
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
    expect(document.activeElement).toBe(card(0).get('[data-test="edit"]').element);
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

  it('keeps a form that was reopened on the same poster when the first save lands late', async () => {
    const patch = heldPatch();
    await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-above"]').setValue('First');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await pressEscape();
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(false);
    await openEdit(0);
    await wrapper.get('[data-test="edit-above"]').setValue('Second');
    await patch.answer('First');
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect(input('[data-test="edit-above"]').value).toBe('Second');
  });

  it('sends one PATCH when the form is submitted twice', async () => {
    const patch = heldPatch();
    const calls = await open(patch.handlers);
    await openEdit(0);
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await wrapper.get('[data-test="edit-form"]').trigger('submit');
    await patch.answer('Dune');
    expect(calls.filter((c) => c.method === 'PATCH')).toHaveLength(1);
  });

  it('keeps the second form open when the first save lands late', async () => {
    let release!: (r: Response) => void;
    const gate = new Promise<Response>((resolve) => (release = resolve));
    await open({ 'PATCH /posters/1': () => gate });
    // Save poster 1, and open poster 2's form before the answer arrives.
    await wrapper.get('[data-test="edit"]').trigger('click');
    await wrapper.get('[data-test="edit-above"]').setValue('First');
    await wrapper.get('[data-test="save-edit"]').trigger('click');
    await flushPromises();
    const cards = wrapper.findAll('[data-test="poster-card"]');
    await cards[1].get('[data-test="edit"]').trigger('click');
    await flushPromises();
    await wrapper.get('[data-test="edit-above"]').setValue('Second');
    release(json({ ...POSTERS[0], title_above: 'First', title_below: null }));
    await flushPromises();
    // The late answer closes only the form it was saving, not the open one.
    expect(wrapper.find('[data-test="edit-form"]').exists()).toBe(true);
    expect((wrapper.get('[data-test="edit-above"]').element as HTMLInputElement).value).toBe('Second');
  });
});

describe('poster preview', () => {
  const dialog = () => wrapper.get('[data-test="preview-dialog"]');
  const isOpen = () => (dialog().element as HTMLDialogElement).open;

  it.each(['view', 'poster-image'])('shows the whole poster with its text, from %s', async (from) => {
    await open();
    expect(isOpen()).toBe(false);
    await card(0).get(`[data-test="${from}"]`).trigger('click');
    expect(isOpen()).toBe(true);
    expect(wrapper.get('[data-test="preview-image"]').attributes('src')).toBe('/images/dune.jpg');
    expect(dialog().get('.banner').text()).toBe('Dune');
    await dialog().get('[aria-label="Close"]').trigger('click');
    expect(isOpen()).toBe(false);
  });

  it('closes on a click beside it, not on one inside', async () => {
    await open();
    await card(0).get('[data-test="view"]').trigger('click');
    const el = dialog().element;
    vi.spyOn(el, 'getBoundingClientRect').mockReturnValue(new DOMRect(100, 100, 200, 200));
    await dialog().trigger('click', { clientX: 105, clientY: 105 });
    await wrapper.get('[data-test="preview-image"]').trigger('click', { clientX: 1, clientY: 1 });
    expect(isOpen()).toBe(true);
    await dialog().trigger('click', { clientX: 20, clientY: 20 });
    expect(isOpen()).toBe(false);
  });
});
