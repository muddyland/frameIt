import { describe, expect, it } from 'vitest';

import { minutesSeconds, timeSince } from './format';

describe('timeSince', () => {
  const now = Date.parse('2026-12-22T07:00:00Z');
  it.each([
    [null, 'never'],
    ['garbage', 'never'],
    ['2026-12-22T07:00:09Z', 'just now'],
    ['2026-12-22T06:59:56Z', 'just now'],
    ['2026-12-22T06:59:01Z', '59s ago'],
    ['2026-12-22T06:59:00Z', '1m ago'],
    ['2026-12-22T06:00:00Z', '1h ago'],
    ['2026-12-20T07:00:00Z', '2d ago'],
  ])('%s → %s', (iso, text) => {
    expect(timeSince(iso, now)).toBe(text);
  });
});

describe('minutesSeconds', () => {
  it('pads the seconds', () => {
    expect(minutesSeconds(301)).toBe('5:01');
    expect(minutesSeconds(9)).toBe('0:09');
  });
});
