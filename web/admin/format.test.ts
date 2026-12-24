import { describe, expect, it } from 'vitest';

import { minutesSeconds, timeLeft, timeSince, uptime } from './format';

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

describe('uptime and timeLeft', () => {
  it.each([
    [59, '0m'],
    [3_599, '59m'],
    [3_600, '1h 0m'],
    [90_061, '1d 1h'],
  ])('%i s up → %s', (s, text) => {
    expect(uptime(s)).toBe(text);
  });

  it.each([
    [-1, '0s'],
    [59_999, '59s'],
    [61_000, '1m 1s'],
    [3_600_000, '1h 0m'],
  ])('%i ms left → %s', (ms, text) => {
    expect(timeLeft(ms)).toBe(text);
  });
});

describe('minutesSeconds', () => {
  it('pads the seconds', () => {
    expect(minutesSeconds(301)).toBe('5:01');
    expect(minutesSeconds(9)).toBe('0:09');
  });
});
