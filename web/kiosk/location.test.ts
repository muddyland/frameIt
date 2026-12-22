import { describe, expect, it } from 'vitest';

import { parseKioskLocation } from './location';

describe('parseKioskLocation', () => {
  it('reads the frame id from the query and the token from the fragment', () => {
    expect(parseKioskLocation({ search: '?frame=7', hash: '#t=abc123' })).toEqual({
      frameId: 7,
      token: 'abc123',
    });
  });

  it('rejects ids that are not positive integers', () => {
    for (const search of ['', '?frame=', '?frame=0', '?frame=-1', '?frame=7x', '?frame=1e3', '?frame=07']) {
      expect(parseKioskLocation({ search, hash: '' }).frameId, search).toBeNull();
    }
  });

  it('treats a missing or empty token as null', () => {
    expect(parseKioskLocation({ search: '?frame=1', hash: '' }).token).toBeNull();
    expect(parseKioskLocation({ search: '?frame=1', hash: '#t=' }).token).toBeNull();
  });
});
