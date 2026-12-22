/**
 * The kiosk URL is `/kiosk/?frame=<id>#t=<frame token>` (Contract 1). The
 * token rides in the fragment so it never reaches a server access log or a
 * Referer header; only the page's own API calls send it.
 */
export interface KioskLocation {
  frameId: number | null;
  token: string | null;
}

export function parseKioskLocation(loc: Pick<Location, 'search' | 'hash'>): KioskLocation {
  const raw = new URLSearchParams(loc.search).get('frame');
  const id = raw !== null && /^[1-9][0-9]{0,9}$/.test(raw) ? Number(raw) : null;
  const token = new URLSearchParams(loc.hash.replace(/^#/, '')).get('t');
  return { frameId: id, token: token || null };
}
