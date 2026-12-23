import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Poster } from '../api/types';
import { json, resetClient, serve, type Handler } from '../testing';
import { usePostersStore } from './posters';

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

const POSTERS: Poster[] = [
  poster({ id: 1, filename: 'one.jpg', url: '/images/one.jpg', title_above: 'Dune' }),
  poster({ id: 2, filename: 'two.jpg', url: '/images/two.jpg', title_above: '', sort_order: 1 }),
  poster({ id: 3, filename: 'three.jpg', url: '/images/three.jpg', sort_order: 2, active: false }),
];

function handlers(over: Record<string, Handler> = {}): Record<string, Handler> {
  return {
    'GET /posters': () => json(POSTERS),
    ...over,
  };
}

beforeEach(() => {
  setActivePinia(createPinia());
  resetClient();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe('posters store', () => {
  it('loads the library and keeps it when a later load fails', async () => {
    let fail = false;
    const calls = serve(
      handlers({
        'GET /posters': () => (fail ? json({ detail: 'boom' }, 500) : json(POSTERS)),
      }),
    );
    const store = usePostersStore();
    await store.load();
    expect(store.posters).toHaveLength(3);
    expect(store.error).toBeNull();

    fail = true;
    await store.load();
    expect(store.posters).toHaveLength(3);
    expect(store.error).toBe('boom');
    expect(calls.filter((c) => c.path === '/posters')).toHaveLength(2);
  });

  it('sends one POST per file, with the titles and progress per file', async () => {
    const uploaded = poster({ id: 4, filename: 'four.jpg', url: '/images/four.jpg' });
    const calls = serve(
      handlers({
        'POST /posters': () => json(uploaded, 201),
      }),
    );
    const store = usePostersStore();
    await store.load();
    const files = [
      new File(['a'], 'a.jpg', { type: 'image/jpeg' }),
      new File(['b'], 'b.png', { type: 'image/png' }),
    ];
    const progress: Array<[number, number]> = [];
    const outcomes = await store.upload(
      files,
      { titleAbove: ' Banner ', titleBelow: '', active: true },
      (done, total) => progress.push([done, total]),
    );
    expect(outcomes.map((o) => o.ok)).toEqual([true, true]);
    expect(progress).toEqual([
      [1, 2],
      [2, 2],
    ]);
    const posts = calls.filter((c) => c.method === 'POST' && c.path === '/posters');
    expect(posts).toHaveLength(2);
    // The titles are trimmed; an empty one goes as an empty string, which the
    // server reads as "use the default" on upload.
    const first = posts[0].body as FormData;
    expect((first.get('file') as File).name).toBe('a.jpg');
    expect(first.get('title_above')).toBe('Banner');
    expect(first.get('title_below')).toBe('');
    expect(first.get('active')).toBe('true');
    // The list is reloaded once after the batch.
    expect(calls.filter((c) => c.path === '/posters' && c.method === 'GET')).toHaveLength(2);
  });

  it('reports a refused file without stopping the batch', async () => {
    let n = 0;
    const calls = serve(
      handlers({
        'POST /posters': () => {
          n += 1;
          return n === 1 ? json({ detail: 'that file is not a valid JPEG, PNG, WebP or GIF image' }, 400) : json(poster({ id: 5 }), 201);
        },
      }),
    );
    const store = usePostersStore();
    await store.load();
    const outcomes = await store.upload(
      [new File(['a'], 'bad.txt'), new File(['b'], 'good.jpg')],
      { titleAbove: '', titleBelow: '', active: true },
    );
    expect(outcomes).toEqual([
      { name: 'bad.txt', ok: false, error: 'that file is not a valid JPEG, PNG, WebP or GIF image' },
      { name: 'good.jpg', ok: true, error: null },
    ]);
    expect(calls.filter((c) => c.method === 'POST' && c.path === '/posters')).toHaveLength(2);
  });

  it('reorders locally while dragging, and sends the order when the drag ends', async () => {
    const calls = serve(handlers({ 'POST /posters/reorder': () => json({ ok: true }) }));
    const store = usePostersStore();
    await store.load();
    expect(store.posters?.map((p) => p.id)).toEqual([1, 2, 3]);

    store.previewMove(3, 0);
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);
    // Nothing sent yet while the drag is on.
    expect(calls.some((c) => c.path === '/posters/reorder')).toBe(false);

    await store.commitOrder();
    const reorder = calls.find((c) => c.path === '/posters/reorder');
    expect(reorder?.body).toEqual({ ids: [3, 1, 2] });

    // A second commit with the same order sends nothing.
    await store.commitOrder();
    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(1);
  });

  it('goes back to the server’s order when the reorder fails', async () => {
    const calls = serve(
      handlers({
        'POST /posters/reorder': () => json({ detail: 'nope' }, 400),
      }),
    );
    const store = usePostersStore();
    await store.load();
    store.previewMove(1, 2);
    expect(store.posters?.map((p) => p.id)).toEqual([2, 3, 1]);
    await expect(store.commitOrder()).rejects.toThrow('nope');
    // The failed commit reloaded, so the grid shows the server's order again.
    expect(store.posters?.map((p) => p.id)).toEqual([1, 2, 3]);
    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(1);
  });

  it('patches a poster and keeps null and "" apart in the answer', async () => {
    serve(
      handlers({
        'PATCH /posters/2': () => json(poster({ id: 2, title_above: null, title_below: '' })),
      }),
    );
    const store = usePostersStore();
    await store.load();
    const updated = await store.patch(2, { title_above: null, title_below: '' });
    expect(updated.title_above).toBeNull();
    expect(store.posters?.find((p) => p.id === 2)?.title_above).toBeNull();
    expect(store.posters?.find((p) => p.id === 2)?.title_below).toBe('');
  });

  it('deletes a poster from the list', async () => {
    const calls = serve(
      handlers({
        'DELETE /posters/2': () => new Response(null, { status: 204 }),
      }),
    );
    const store = usePostersStore();
    await store.load();
    await store.remove(2);
    expect(store.posters?.map((p) => p.id)).toEqual([1, 3]);
    expect(calls.some((c) => c.method === 'DELETE' && c.path === '/posters/2')).toBe(true);
  });

  it('does not let a slow load bring back a removed poster', async () => {
    let current: Poster[] = [...POSTERS];
    let release!: (r: Response) => void;
    let held = false;
    let loadStarted!: () => void;
    const loadIssued = new Promise<void>((resolve) => (loadStarted = resolve));
    serve({
      'GET /posters': () => {
        if (held) {
          loadStarted();
          return new Promise<Response>((resolve) => (release = resolve));
        }
        return json(current);
      },
      'DELETE /posters/2': () => {
        current = current.filter((p) => p.id !== 2);
        return new Response(null, { status: 204 });
      },
    });
    const store = usePostersStore();
    await store.load();
    held = true;
    const slow = store.load();
    await loadIssued;
    await store.remove(2);
    expect(store.posters?.map((p) => p.id)).toEqual([1, 3]);
    // Answered before the delete, arriving after it: it claims the poster is
    // still there. The delete marks the answer stale, and the reload that
    // follows shows the server's truth.
    held = false;
    release(json(POSTERS));
    await slow;
    expect(store.posters?.map((p) => p.id)).toEqual([1, 3]);
  });

  it('still shows an uploaded poster when a delete lands during the reload', async () => {
    const uploaded = poster({ id: 4, filename: 'four.jpg', url: '/images/four.jpg' });
    let current: Poster[] = [...POSTERS];
    let release!: (r: Response) => void;
    let held = false;
    let reloadStarted!: () => void;
    const reloadIssued = new Promise<void>((resolve) => (reloadStarted = resolve));
    serve({
      'GET /posters': () => {
        if (held) {
          reloadStarted();
          return new Promise<Response>((resolve) => (release = resolve));
        }
        return json(current);
      },
      'POST /posters': () => {
        current = [...current, uploaded];
        return json(uploaded, 201);
      },
      'DELETE /posters/1': () => {
        current = current.filter((p) => p.id !== 1);
        return new Response(null, { status: 204 });
      },
    });
    const store = usePostersStore();
    await store.load();
    held = true;
    // The upload's reload is in flight when a delete lands on another poster.
    const uploading = store.upload(
      [new File(['x'], 'four.jpg', { type: 'image/jpeg' })],
      { titleAbove: '', titleBelow: '', active: true },
    );
    await reloadIssued;
    await store.remove(1);
    // The reload answers with the upload but the poster deleted since, and it
    // started before the delete, so it is stale. Dropping it would lose the
    // uploaded poster, so the store loads again: the upload stays, the
    // deleted one does not come back.
    held = false;
    release(json([...POSTERS, uploaded]));
    await uploading;
    expect(store.posters?.map((p) => p.id)).toEqual([2, 3, 4]);
  });

  it('keeps the committed order when a load answers while the reorder POST is in flight', async () => {
    // #38 case 1: a load that started before the drag answers with the old
    // order while the reorder POST is still in flight. The POST's success
    // must not leave the grid showing the order the server no longer has.
    let heldLoad = false;
    let heldPost = false;
    let loadIssued!: () => void;
    let postIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    const postStarted = new Promise<void>((resolve) => (postIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    let releasePost!: (r: Response) => void;
    const calls = serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(POSTERS);
      },
      'POST /posters/reorder': () => {
        if (heldPost) {
          postIssued();
          return new Promise<Response>((resolve) => (releasePost = resolve));
        }
        return json({ ok: true });
      },
    });
    const store = usePostersStore();
    await store.load();

    // A load is in flight, then a drag commits a new order.
    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    store.previewMove(3, 0);
    heldPost = true;
    const committing = store.commitOrder();
    await postStarted;

    // The load answers with the old order while the POST is still in flight,
    // and then the POST succeeds.
    heldLoad = false;
    releaseLoad(json(POSTERS));
    await slow;
    heldPost = false;
    releasePost(json({ ok: true }));
    await committing;

    // The grid shows the order the server now holds, not the old one.
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);

    // A follow-up drag that changes nothing sends nothing: the grid matches the
    // server's order, so a commit can't overwrite it with a stale one. (Poster
    // 3 is already at index 0, so this move is a no-op.)
    store.previewMove(3, 0);
    await store.commitOrder();
    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(1);
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);
  });

  it('goes back to the server’s order when the reorder and the reload both fail', async () => {
    // #38 case 2: the catch of a failed reorder reloads, but if the server is
    // unreachable that load fails too. The grid must not keep the unsaved order.
    let loads = 0;
    serve({
      'GET /posters': () => {
        loads += 1;
        return loads === 1 ? json(POSTERS) : json({ detail: 'unreachable' }, 500);
      },
      'POST /posters/reorder': () => json({ detail: 'nope' }, 500),
    });
    const store = usePostersStore();
    await store.load();
    expect(store.posters?.map((p) => p.id)).toEqual([1, 2, 3]);

    store.previewMove(1, 2);
    expect(store.posters?.map((p) => p.id)).toEqual([2, 3, 1]);

    await expect(store.commitOrder()).rejects.toThrow('nope');
    // The reorder failed and the reload failed too: the grid falls back to the
    // last known server order, not the unsaved preview.
    expect(store.posters?.map((p) => p.id)).toEqual([1, 2, 3]);
  });

  it('keeps a patched poster inactive when a load held across the patch answers with the old list', async () => {
    // Guards the changed() call in patch(): a load in flight across the patch
    // answers with the old list and must not bring the poster back as active.
    let current: Poster[] = POSTERS.map((p) => ({ ...p }));
    let heldLoad = false;
    let loadIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(current);
      },
      'PATCH /posters/2': () => {
        current = current.map((p) => (p.id === 2 ? { ...p, active: false } : p));
        return json(poster({ id: 2, active: false }));
      },
    });
    const store = usePostersStore();
    await store.load();
    expect(store.posters?.find((p) => p.id === 2)?.active).toBe(true);

    // A load is in flight across the patch.
    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    await store.patch(2, { active: false });
    expect(store.posters?.find((p) => p.id === 2)?.active).toBe(false);

    // The held load answers with the old list (poster 2 still active). It was
    // issued before the patch, so it is stale; the reload shows the patch.
    heldLoad = false;
    releaseLoad(json(POSTERS));
    await slow;
    expect(store.posters?.find((p) => p.id === 2)?.active).toBe(false);
  });

  it('keeps the new order when a load held across a complete commitOrder answers with the old order', async () => {
    // Guards the changed() call in commitOrder(): a load in flight across the
    // whole commit answers with the old order and must not bring it back.
    let current: Poster[] = POSTERS.map((p) => ({ ...p }));
    let heldLoad = false;
    let loadIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(current);
      },
      'POST /posters/reorder': (call) => {
        const ids = (call.body as { ids: number[] }).ids;
        current = ids.map((id) => current.find((p) => p.id === id)!);
        return json({ ok: true });
      },
    });
    const store = usePostersStore();
    await store.load();

    // A load is in flight across the whole commit.
    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    store.previewMove(3, 0);
    await store.commitOrder();
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);

    // The held load answers with the old order. It was issued before the
    // commit, so it is stale; the reload shows the server's new order.
    heldLoad = false;
    releaseLoad(json(POSTERS));
    await slow;
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);
  });

  it('keeps the newer of two overlapping reorders when their answers arrive out of order', async () => {
    // #39 case A: two drags commit in quick succession and the second POST
    // answers first. The first answer must not re-sort the grid back to its
    // own, older order: the server holds the second one.
    const server = reorderServer();
    const calls = serve({
      'GET /posters': () => json(server.list()),
      'POST /posters/reorder': server.handler(),
    });
    const store = usePostersStore();
    await store.load();

    store.previewMove(3, 0);
    const first = store.commitOrder();
    store.previewMove(1, 0);
    const second = store.commitOrder();
    await server.arrived(2);
    expect(server.order()).toEqual([1, 3, 2]);

    // The second answer arrives first, then the first.
    server.release(1);
    await second;
    server.release(0);
    await first;

    expect(store.posters?.map((p) => p.id)).toEqual([1, 3, 2]);
    expect(server.order()).toEqual([1, 3, 2]);
    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(2);
  });

  it('keeps the order being saved when a drag preview is open as the reorder answers', async () => {
    // #39 case B: a load answers mid-POST with the old order, the user starts
    // the next drag, then the POST answers. The grid must not be repaired to
    // an order older than the one being saved, and the next commit must not
    // undo the first reorder.
    const server = reorderServer();
    let heldLoad = false;
    let loadIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    const calls = serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(server.list());
      },
      'POST /posters/reorder': server.handler(),
    });
    const store = usePostersStore();
    await store.load();

    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    store.previewMove(3, 0);
    const committing = store.commitOrder();
    await server.arrived(1);

    // The load answers with the old order while the POST is in flight; the
    // grid keeps the order being saved.
    heldLoad = false;
    releaseLoad(json(POSTERS));
    await slow;
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);

    // The next drag is a no-op against the kept order, and the commit after
    // the POST answers must not send an order that undoes the first reorder.
    store.previewMove(1, 1);
    server.release(0);
    await committing;
    await store.commitOrder();
    expect(server.order()).toEqual([3, 1, 2]);
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);
    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(1);
  });

  it('keeps the order being saved when a delete lands mid-reorder', async () => {
    // #39 case C: as case B, with remove(2) in place of the next drag. The
    // grid shows the deletion on top of the kept order, not the old order.
    const server = reorderServer();
    let heldLoad = false;
    let loadIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(server.list());
      },
      'POST /posters/reorder': server.handler(),
      'DELETE /posters/2': () => {
        server.remove(2);
        return new Response(null, { status: 204 });
      },
    });
    const store = usePostersStore();
    await store.load();

    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    store.previewMove(3, 0);
    const committing = store.commitOrder();
    await server.arrived(1);

    heldLoad = false;
    releaseLoad(json(POSTERS));
    await slow;
    await store.remove(2);
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1]);

    server.release(0);
    await committing;
    // The grid still shows the delete on top of the saved order, and the
    // server agrees: 3 first, 2 gone.
    expect(server.order()).toEqual([3, 1]);
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1]);
  });

  it('sorts a poster the saved order does not name last when a load answers mid-reorder', async () => {
    // #39 case D: the fallback of sortBy. A load answers mid-POST with a
    // poster the order being saved does not know (uploaded while it ran):
    // that poster goes last, not first. This passes with `?? place.size`
    // and fails with `?? 0`.
    const server = reorderServer();
    let heldLoad = false;
    let loadIssued!: () => void;
    const loadStarted = new Promise<void>((resolve) => (loadIssued = resolve));
    let releaseLoad!: (r: Response) => void;
    const uploaded = poster({ id: 4, filename: 'four.jpg', url: '/images/four.jpg' });
    serve({
      'GET /posters': () => {
        if (heldLoad) {
          loadIssued();
          return new Promise<Response>((resolve) => (releaseLoad = resolve));
        }
        return json(server.list());
      },
      'POST /posters/reorder': server.handler(),
    });
    const store = usePostersStore();
    await store.load();

    heldLoad = true;
    const slow = store.load();
    await loadStarted;
    store.previewMove(3, 0);
    const committing = store.commitOrder();
    await server.arrived(1);

    // The load answers with the old order plus a poster uploaded since.
    heldLoad = false;
    releaseLoad(json([...POSTERS, uploaded]));
    await slow;

    server.release(0);
    await committing;
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2, 4]);
  });

  it('sends a drag back to the old position even while the first reorder POST is in flight', async () => {
    // #39 case E: drag 3 to the front, then back to the end before the POST
    // answers. The second commit compares against the order being saved, not
    // the stale server order, so it sends: the server must not keep the
    // abandoned order.
    const server = reorderServer();
    const calls = serve({
      'GET /posters': () => json(server.list()),
      'POST /posters/reorder': server.handler(),
    });
    const store = usePostersStore();
    await store.load();

    store.previewMove(3, 0);
    const first = store.commitOrder();
    await server.arrived(1);
    store.previewMove(3, 2);
    const second = store.commitOrder();
    await server.arrived(2);

    expect(calls.filter((c) => c.path === '/posters/reorder')).toHaveLength(2);
    server.release(0);
    await first;
    server.release(1);
    await second;

    expect(store.posters?.map((p) => p.id)).toEqual([1, 2, 3]);
    expect(server.order()).toEqual([1, 2, 3]);
  });
});

/**
 * A reorder fake (#39): applies each reorder when its POST arrives and holds
 * the answer until `release(i)`, so a test can answer POSTs out of order and
 * watch what the store does in between.
 */
function reorderServer() {
  let current: Poster[] = POSTERS.map((p) => ({ ...p }));
  const held: Array<(r: Response) => void> = [];
  const waiters: Array<() => void> = [];
  let arrived = 0;
  function noteArrival() {
    arrived += 1;
    waiters.shift()?.();
  }
  return {
    /** The handler for `POST /posters/reorder`. */
    handler(): Handler {
      return (call) => {
        const ids = (call.body as { ids: number[] }).ids;
        const byId = new Map(current.map((p) => [p.id, p]));
        current = ids.map((id) => byId.get(id)!);
        noteArrival();
        return new Promise<Response>((resolve) => held.push(resolve));
      };
    },
    /** Removes a poster from the fake server's list. */
    remove(id: number) {
      current = current.filter((p) => p.id !== id);
    },
    /** The fake server's list, in its order. */
    list: () => current.map((p) => ({ ...p })),
    /** The fake server's order, by id. */
    order: () => current.map((p) => p.id),
    /** Resolves once at least `n` reorder POSTs have arrived. */
    async arrived(n: number) {
      while (arrived < n) {
        await new Promise<void>((resolve) => waiters.push(resolve));
      }
    },
    /** Releases the held answer of the nth POST (0 = first arrived). */
    release(i: number) {
      held[i](json({ ok: true }));
    },
  };
}

describe('posters store: overlapping reorders (#40)', () => {
  /** Reorders land on the fake server only when the test says so. */
  function manual() {
    let order = [1, 2, 3];
    let failLoad = false;
    const byId = new Map(POSTERS.map((p) => [p.id, p]));
    const posts: Array<{ land: () => void; fail: () => void }> = [];
    serve({
      'GET /posters': () => (failLoad ? json({ detail: 'down' }, 500) : json(order.map((id) => byId.get(id)!))),
      'POST /posters/reorder': (call) => {
        const ids = (call.body as { ids: number[] }).ids;
        return new Promise<Response>((resolve) =>
          posts.push({
            land: () => {
              order = ids;
              resolve(json({ ok: true }));
            },
            fail: () => resolve(json({ detail: 'nope' }, 500)),
          }),
        );
      },
    });
    return { posts, order: () => order, failLoads: () => { failLoad = true; } };
  }

  /** Two reorders in flight: [3,1,2], then [1,3,2]. */
  async function two() {
    const server = manual();
    const store = usePostersStore();
    await store.load();
    store.previewMove(3, 0);
    const first = store.commitOrder();
    store.previewMove(1, 0);
    const second = store.commitOrder();
    await vi.waitFor(() => expect(server.posts).toHaveLength(2));
    const grid = () => store.posters?.map((p) => p.id);
    return { server, store, first, second, grid };
  }

  it('reloads when the newer reorder fails and the older one lands last (T1)', async () => {
    // The second POST answers 500 and its reload shows [1,2,3]; then the
    // first lands. The server holds [3,1,2], so the grid must reload once
    // the batch settles instead of keeping [1,2,3].
    const { server, first, second, grid } = await two();
    server.posts[1].fail();
    await expect(second).rejects.toThrow('nope');
    server.posts[0].land();
    await first;
    expect(grid()).toEqual([3, 1, 2]);
    expect(server.order()).toEqual([3, 1, 2]);
  });

  it('reloads when the server ends on the older of two overlapping reorders (T2)', async () => {
    // The newer order lands first, the older one after: the server ends on
    // [3,1,2] while the grid would keep the newer [1,3,2].
    const { server, first, second, grid } = await two();
    server.posts[1].land();
    await second;
    server.posts[0].land();
    await first;
    expect(grid()).toEqual([3, 1, 2]);
    expect(server.order()).toEqual([3, 1, 2]);
  });

  it('keeps the order being saved when an older reorder fails (T3)', async () => {
    // Guards the `pending === ids` condition in the catch: the failed older
    // POST must not drop the newer order being saved.
    const { server, first, second, grid } = await two();
    server.posts[0].fail();
    await expect(first).rejects.toThrow('nope');
    expect(grid()).toEqual([1, 3, 2]);
    server.posts[1].land();
    await second;
    expect(grid()).toEqual([1, 3, 2]);
  });

  it('keeps the order being saved across a load after the older reorder lands (T4)', async () => {
    // Guards `if (pending === ids) pending = null`: the older POST's answer
    // must not clear the newer order still being saved, or a load would
    // bring the server's older order back into the grid.
    const { server, store, first, second, grid } = await two();
    server.posts[0].land();
    await first;
    await store.load();
    expect(grid()).toEqual([1, 3, 2]);
    server.posts[1].land();
    await second;
    expect(grid()).toEqual([1, 3, 2]);
  });

  it('cancels a preview back to the order being saved while reorders are in flight (T5)', async () => {
    // Guards `cancelOrder` using `pending ?? serverOrder`: with both POSTs
    // in flight the grid goes back to the order being saved, [1,3,2], not
    // the server's older [1,2,3].
    const { store, grid } = await two();
    store.previewMove(2, 0);
    store.cancelOrder();
    expect(grid()).toEqual([1, 3, 2]);
  });

  it('keeps the saved order when a cancel follows a failed reload of overlapping reorders (T6)', async () => {
    // Guards the `n > saved` condition: the older answer must not overwrite
    // serverOrder, so a later cancelOrder still sorts by [1,3,2] even when
    // the settle reload fails.
    const { server, store, first, second, grid } = await two();
    server.failLoads();
    server.posts[1].land();
    await second;
    server.posts[0].land();
    await first;
    store.previewMove(2, 0);
    store.cancelOrder();
    expect(grid()).toEqual([1, 3, 2]);
  });

  it('reloads when the older reorder answers first but the server applied both (T7)', async () => {
    // As T2, but the older POST answers before the newer one, and applying
    // the orders on the server is separate from answering them. The grid
    // must end on the server's order, [3,1,2].
    let order = [1, 2, 3];
    const byId = new Map(POSTERS.map((p) => [p.id, p]));
    const posts: Array<{ apply: () => void; answer: () => void }> = [];
    serve({
      'GET /posters': () => json(order.map((id) => byId.get(id)!)),
      'POST /posters/reorder': (call) => {
        const ids = (call.body as { ids: number[] }).ids;
        return new Promise<Response>((resolve) =>
          posts.push({
            apply: () => {
              order = ids;
            },
            answer: () => resolve(json({ ok: true })),
          }),
        );
      },
    });
    const store = usePostersStore();
    await store.load();
    store.previewMove(3, 0);
    const first = store.commitOrder();
    store.previewMove(1, 0);
    const second = store.commitOrder();
    await vi.waitFor(() => expect(posts).toHaveLength(2));
    // Apply the newer order, then the older: the server ends on [3,1,2].
    posts[1].apply();
    posts[0].apply();
    // Answer the older POST first, then the newer.
    posts[0].answer();
    await first;
    posts[1].answer();
    await second;
    expect(store.posters?.map((p) => p.id)).toEqual([3, 1, 2]);
  });

  it('sends no extra load for a lone reorder (T8)', async () => {
    // A reorder with nothing else in flight settles with no reload: the one
    // GET /posters is the test's own load.
    const calls = serve({
      'GET /posters': () => json(POSTERS),
      'POST /posters/reorder': () => json({ ok: true }),
    });
    const store = usePostersStore();
    await store.load();
    store.previewMove(3, 0);
    await store.commitOrder();
    expect(calls.filter((c) => c.method === 'POST' && c.path === '/posters/reorder')).toHaveLength(1);
    expect(calls.filter((c) => c.method === 'GET' && c.path === '/posters')).toHaveLength(1);
  });

  it('sends no extra load for a lone reorder after an overlap (T9)', async () => {
    const { server, store, first, second } = await two();
    server.posts[0].land();
    server.posts[1].land();
    await Promise.all([first, second]);
    const calls = serve({ 'POST /posters/reorder': () => json({ ok: true }) });
    store.previewMove(2, 0);
    await store.commitOrder();
    expect(calls.map((c) => c.method)).toEqual(['POST']);
  });
});