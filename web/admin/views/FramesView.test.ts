import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { EnrollmentToken, Frame, FrameAgent } from '../api/types';
import { useConfirmStore } from '../stores/confirm';
import { useFramesStore } from '../stores/frames';
import { useToastStore } from '../stores/toasts';
import { frame, json, mountApp, resetClient, serve, SIGNED_IN, type Handler } from '../testing';

const SUMMARY = {
  posters_active: 0,
  posters_total: 0,
  trailers_active: 0,
  trailers_total: 0,
  trailers_ready: 0,
  trailers_error: 0,
  tokens_unused: 0,
  activity: [],
};

const AGENT: FrameAgent = {
  connected: true,
  version: '2.0.0+old',
  arch: 'arm64',
  hostname: 'kitchen',
  os: 'Debian GNU/Linux 13 (trixie)',
  last_seen: '2026-12-23T09:59:00Z',
  update_available: false,
};
const KITCHEN = frame({ id: 2, name: 'Kitchen', agent: AGENT });

const SECRET = 'enroll-shown-once-4444';
const COMMAND = `curl -sSL http://frameit/install.sh | sudo bash -s -- --token ${SECRET}`;
const inHours = (h: number) => new Date(Date.now() + h * 3_600_000).toISOString();

function token(over: Partial<EnrollmentToken> = {}): EnrollmentToken {
  return {
    id: 7,
    created_at: '2026-12-23T10:00:00Z',
    expires_at: inHours(2),
    used_at: null,
    frame_id: null,
    ...over,
  };
}

let wrapper: VueWrapper;

async function open(over: Record<string, Handler> = {}, frames: Frame[] = [frame()]) {
  const calls = serve({
    'GET /auth/session': () => json(SIGNED_IN),
    'GET /settings': () => json({ dashboard_refresh_seconds: 30 }),
    'GET /frames': () => json(frames),
    'GET /dashboard/summary': () => json(SUMMARY),
    'GET /enrollment-tokens': () => json([]),
    'GET /posters': () => json([]),
    'GET /trailers': () => json([]),
    ...over,
  });
  ({ wrapper } = await mountApp('/frames'));
  return calls;
}

const get = (name: string) => wrapper.get(`[data-test="${name}"]`);
const label = (text: string) => wrapper.get<HTMLButtonElement>(`[aria-label="${text}"]`);
const dialogs = () => wrapper.findAll<HTMLDialogElement>('dialog').filter((d) => d.element.open);
const toasts = () => useToastStore().items.map((t) => `${t.kind}: ${t.text}`);

async function answer(yes: boolean) {
  await flushPromises();
  useConfirmStore().answer(yes);
  await flushPromises();
}

async function click(name: string) {
  await get(name).trigger('click');
  await flushPromises();
}

beforeEach(resetClient);

afterEach(() => {
  wrapper?.unmount();
  vi.unstubAllGlobals();
});

describe('the list', () => {
  it('has the buttons of each frame, and Agent only for a connected one', async () => {
    const calls = await open(
      { 'POST /frames/2/command': () => json({ delivered: 1 }) },
      [frame({ content_mode: 'pinned' }), KITCHEN],
    );
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(2);
    expect(label('Agent on Hallway').element.disabled).toBe(true);
    expect(label('Agent on Kitchen').element.disabled).toBe(false);
    // Next does nothing on a pinned frame.
    expect(label('Next item on Hallway').element.disabled).toBe(true);

    await label('Next item on Kitchen').trigger('click');
    await label('Refresh Kitchen').trigger('click');
    await flushPromises();
    const sent = calls.filter((c) => c.path === '/frames/2/command').map((c) => c.body);
    expect(sent).toEqual([{ command: 'next' }, { command: 'refresh' }]);
  });

  it('deletes a frame only after a yes', async () => {
    const calls = await open({ 'DELETE /frames/1': () => new Response(null, { status: 204 }) }, [
      frame(),
      KITCHEN,
    ]);
    await label('Delete Hallway').trigger('click');
    await answer(false);
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);

    await label('Delete Hallway').trigger('click');
    await answer(true);
    expect(calls.filter((c) => c.method === 'DELETE').map((c) => c.path)).toEqual(['/frames/1']);
    expect(wrapper.findAll('[data-test="frame-card"]')).toHaveLength(1);
  });

  it('updates every connected agent that is behind, and names the ones that failed', async () => {
    const behind = { ...AGENT, update_available: true };
    const calls = await open(
      {
        'POST /frames/1/agent/agent.update': () => json({ result: { message: 'ok' } }),
        'POST /frames/2/agent/agent.update': () => json({ detail: 'x' }, 503),
        // Still downloading when the server stopped waiting: not a failure.
        'POST /frames/3/agent/agent.update': () => json({ detail: 'x' }, 504),
      },
      [
        frame({ agent: behind }),
        frame({ id: 2, name: 'Kitchen', agent: behind }),
        frame({ id: 3, name: 'Loft', agent: behind }),
        frame({ id: 4, name: 'Current', agent: AGENT }),
        frame({ id: 5, name: 'Gone', agent: { ...behind, connected: false } }),
      ],
    );
    expect(get('update-all').text()).toBe('Update all (3)');
    await get('update-all').trigger('click');
    await answer(false);
    expect(calls.some((c) => c.path.endsWith('agent.update'))).toBe(false);

    await get('update-all').trigger('click');
    await answer(true);
    expect(calls.filter((c) => c.path.endsWith('agent.update'))).toHaveLength(3);
    expect(toasts()).toEqual(['success: Update sent to 2 frames', 'error: Kitchen: agent offline']);
  });

  it('applies the defaults to all frames after a yes', async () => {
    const calls = await open({ 'POST /frames/apply-defaults': () => json({ updated: 1 }) });
    await get('apply-defaults').trigger('click');
    await answer(true);
    expect(calls.some((c) => c.path === '/frames/apply-defaults')).toBe(true);
    expect(toasts()).toEqual(['success: Defaults applied to 1 frame']);
  });

  it('closes the agent panel when its frame disappears', async () => {
    let list = [frame(), KITCHEN];
    await open({ 'GET /frames': () => json(list) });
    await label('Agent on Kitchen').trigger('click');
    await flushPromises();
    expect(dialogs()[0].text()).toContain('Agent: Kitchen');
    list = [frame()];
    await useFramesStore().refresh();
    await flushPromises();
    expect(dialogs()).toHaveLength(0);
  });
});

describe('enrollment', () => {
  const created = (over: Partial<EnrollmentToken> = {}) =>
    json({ ...token({ id: 9, ...over }), token: SECRET, install_command: COMMAND }, 201);

  it('shows the install command until the dialog closes, and nowhere after', async () => {
    const calls = await open({ 'POST /enrollment-tokens': () => created() });
    await click('add-frame');
    await click('generate');
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({});
    expect(get('install-command').text()).toBe(COMMAND);
    expect(get('expiry').text()).toMatch(/Expires in (2h 0m|1h 59m)/);

    await click('done');
    expect(dialogs()).toHaveLength(0);
    await click('add-frame');
    expect(document.body.innerHTML).not.toContain(SECRET);
  });

  it('adds --user, but only a name the installer accepts', async () => {
    await open({ 'POST /enrollment-tokens': () => created() });
    await click('add-frame');
    await click('generate');
    await get('other-user').get('input').setValue(true);
    await get('user').setValue('x; reboot');
    expect(get('install-command').text()).not.toContain('reboot');
    expect(get('copy-command').attributes('disabled')).toBeDefined();
    await get('user').setValue('kiosk');
    expect(get('install-command').text()).toBe(`${COMMAND} --user kiosk`);
  });

  it('re-enrolls a frame from its menu, and says when the token is used', async () => {
    let list: EnrollmentToken[] = [];
    const calls = await open({
      'GET /enrollment-tokens': () => json(list),
      'POST /enrollment-tokens': () => created({ frame_id: 1 }),
    });
    await label('More for Hallway').trigger('click');
    await click('reenroll');
    expect(dialogs()[0].text()).toContain('Re-enroll Hallway');
    await click('generate');
    expect(calls.find((c) => c.method === 'POST')?.body).toEqual({ frame_id: 1 });

    list = [token({ id: 9, frame_id: 1, used_at: '2026-12-23T10:05:00Z' })];
    await useFramesStore().refresh();
    await flushPromises();
    expect(get('expiry').text()).toContain('Used');
  });

  it('hands keyboard focus back to the menu button when re-enrolling', async () => {
    await open({ 'POST /enrollment-tokens': () => created() });
    await label('More for Hallway').trigger('click');
    // Where a keyboard user's focus is: on the menu item they are about to
    // press. The item leaves the document when the menu closes.
    wrapper.get<HTMLButtonElement>('[data-test="reenroll"]').element.focus();
    // What the browser has focused at the moment the dialog opens. Without
    // the focus hand-back that is the removed item or the body, and closing
    // the dialog then leaves the keyboard user at the top of the page.
    const focusedAtOpen: (Element | null)[] = [];
    const realShowModal = HTMLDialogElement.prototype.showModal;
    const spy = vi
      .spyOn(HTMLDialogElement.prototype, 'showModal')
      .mockImplementation(function (this: HTMLDialogElement) {
        focusedAtOpen.push(document.activeElement);
        return realShowModal.call(this);
      });
    await click('reenroll');
    spy.mockRestore();
    expect(focusedAtOpen).toHaveLength(1);
    expect(focusedAtOpen[0]).toBe(label('More for Hallway').element);
  });

  it('lists the tokens and revokes an unused one', async () => {
    let list = [
      token({ frame_id: 1 }),
      token({ id: 6, expires_at: inHours(-1) }),
      token({ id: 5, used_at: '2026-12-20T10:05:00Z', frame_id: 99 }),
    ];
    const calls = await open({
      'GET /enrollment-tokens': () => json(list),
      'DELETE /enrollment-tokens/7': () => {
        list = list.slice(1);
        return new Response(null, { status: 204 });
      },
    });
    const unused = wrapper.findAll('[data-test="unused-token"]').map((t) => t.text());
    expect(unused[0]).toMatch(/#7 · Hallway · expires in (2h 0m|1h 59m)/);
    expect(unused[1]).toContain('#6 · New frame · expired');
    expect(get('used-token').text()).toContain('#5 · Frame 99 · used');

    await label('Revoke token 7').trigger('click');
    await flushPromises();
    expect(calls.some((c) => c.method === 'DELETE')).toBe(true);
    expect(wrapper.findAll('[data-test="unused-token"]')).toHaveLength(1);
  });
});

describe('configure', () => {
  const POSTER = {
    id: 3,
    filename: 'alien.jpg',
    url: '/images/alien.jpg',
    title_above: 'Alien',
    title_below: null,
    sort_order: 0,
    active: true,
    created_at: '2026-12-01T00:00:00Z',
  };
  const TRAILER = {
    id: 3,
    youtube_id: 'abc',
    title: 'Dune',
    active: true,
    created_at: '2026-12-01T00:00:00Z',
    cache_status: 'ready',
    cached_url: '/videos/abc.mp4',
    thumb_url: '/images/dune.jpg',
    download_attempts: 1,
    last_error: null,
  };

  async function configure(over: Record<string, Handler> = {}, f = frame()) {
    const calls = await open(
      {
        'GET /posters': () => json([POSTER, { ...POSTER, id: 4, title_above: 'Off', active: false }]),
        'GET /trailers': () => json([TRAILER]),
        'PATCH /frames/1': (c) => json({ ...f, ...(c.body as Partial<Frame>) }),
        ...over,
      },
      [f],
    );
    await label(`Configure ${f.name}`).trigger('click');
    await flushPromises();
    return calls;
  }

  const submit = async () => {
    await get('configure-dialog').get('form').trigger('submit');
    await flushPromises();
  };
  const patches = (calls: { method: string; body: unknown }[]) =>
    calls.filter((c) => c.method === 'PATCH').map((c) => c.body);

  it('saves all fields and closes', async () => {
    const calls = await configure();
    await get('name').setValue('Hall');
    await get('rotation').setValue('90');
    await get('interval').setValue('600');
    await get('now-playing').get('input').setValue(true);
    await submit();
    expect(patches(calls)).toEqual([
      {
        name: 'Hall',
        rotation: 90,
        interval_seconds: 600,
        content_mode: 'pool',
        pinned_type: null,
        pinned_id: null,
        show_now_playing: true,
      },
    ]);
    expect(dialogs()).toHaveLength(0);
    expect(get('frame-card').text()).toContain('Hall');
  });

  it('refuses a bad interval and a pin without an item, before asking the server', async () => {
    const calls = await configure();
    await get('interval').setValue('9');
    await submit();
    expect(get('configure-dialog').text()).toContain('Must be a whole number from 10 to 86400.');
    await get('interval').setValue('10');
    await get('content-mode').setValue('pinned');
    await submit();
    expect(get('pinned-error').text()).toBe('Pick the item to show.');
    expect(patches(calls)).toEqual([]);
  });

  it('pins an active item, and forgets it when the type changes', async () => {
    const calls = await configure();
    await get('content-mode').setValue('pinned');
    expect(get('picker').text()).toContain('Alien');
    expect(get('picker').text()).not.toContain('Off');
    await get('picker').get('input').setValue(true);

    // Poster 3 and trailer 3 are different things.
    await get('pinned-type').setValue('trailer');
    expect(get('picker').text()).toContain('Dune');
    await submit();
    expect(patches(calls)).toEqual([]);

    await get('picker').get('input').setValue(true);
    await submit();
    expect(patches(calls)[0]).toMatchObject({
      content_mode: 'pinned',
      pinned_type: 'trailer',
      pinned_id: 3,
    });
  });

  it('shows a pinned item that is inactive now', async () => {
    await configure({}, frame({ content_mode: 'pinned', pinned_type: 'poster', pinned_id: 4 }));
    expect(get('picker').text()).toContain('Off');
    expect(get('pinned-inactive').text()).toContain('inactive or deleted');
  });

  it('fills in the defaults without saving them', async () => {
    const calls = await configure({
      'GET /settings': () =>
        json({
          dashboard_refresh_seconds: 30,
          default_rotation: 270,
          default_interval_seconds: 45,
          default_content_mode: 'pool',
          default_pinned_type: '',
          default_pinned_id: null,
        }),
    });
    await click('use-defaults');
    expect(get('interval').element).toHaveProperty('value', '45');
    expect(patches(calls)).toEqual([]);
    await submit();
    expect(patches(calls)[0]).toMatchObject({ rotation: 270, interval_seconds: 45 });
  });

  it('stays open with the input when saving fails', async () => {
    await configure({ 'PATCH /frames/1': () => json({ detail: 'database is locked' }, 500) });
    await get('name').setValue('Hall');
    await submit();
    expect(dialogs()).toHaveLength(1);
    expect(get('name').element).toHaveProperty('value', 'Hall');
    expect(toasts()).toEqual(['error: database is locked']);
  });
});
