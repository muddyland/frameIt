import { describe, expect, it, vi } from 'vitest';

import { readLines } from './lines';

/** One chunk per read. */
function stream(chunks: Uint8Array[], cancel = vi.fn()) {
  const queue = [...chunks];
  return new ReadableStream<Uint8Array>(
    {
      pull(c) {
        const next = queue.shift();
        if (next) c.enqueue(next);
        else c.close();
      },
      cancel,
    },
    { highWaterMark: 0 },
  );
}

const bytes = (s: string) => new TextEncoder().encode(s);

async function collect(chunks: Uint8Array[]) {
  const out: string[] = [];
  for await (const line of readLines(stream(chunks))) out.push(line);
  return out;
}

describe('readLines', () => {
  it('gives the same lines wherever the chunks are cut', async () => {
    const all = bytes('é1\r\n\n€ two\nlast');
    const expected = ['é1', '', '€ two', 'last'];
    for (let cut = 0; cut <= all.length; cut++) {
      expect(await collect([all.slice(0, cut), all.slice(cut)]), `cut at ${cut}`).toEqual(expected);
    }
    expect(await collect([...all].map((b) => Uint8Array.of(b)))).toEqual(expected);
  });

  it('yields nothing for an empty stream, and no extra line after a final newline', async () => {
    expect(await collect([])).toEqual([]);
    expect(await collect([bytes('a\n')])).toEqual(['a']);
  });

  it('delivers a line before the stream ends', async () => {
    const lines = readLines(new ReadableStream({ start: (c) => c.enqueue(bytes('now\nlat')) }));
    expect(await lines.next()).toEqual({ done: false, value: 'now' });
  });

  it('cancels the stream when the loop is left early', async () => {
    const cancel = vi.fn();
    for await (const line of readLines(stream([bytes('a\nb\n'), bytes('c\n')], cancel))) {
      expect(line).toBe('a');
      break;
    }
    expect(cancel).toHaveBeenCalledOnce();
  });
});
