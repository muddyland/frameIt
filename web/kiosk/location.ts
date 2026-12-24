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

/** Reads the page's address and takes the token out of it. */
export function takeKioskLocation(): KioskLocation {
  const { pathname, search, hash } = window.location;
  const taken = parseKioskLocation({ search, hash });
  if (hash) window.history.replaceState(null, '', pathname + search);
  return taken;
}

/**
 * Loads the page again. The token is only in memory by now, so it goes back
 * into the fragment first; without it the new page would be refused.
 */
export function reloadKiosk(token: string | null) {
  const { pathname, search } = window.location;
  if (token) window.history.replaceState(null, '', `${pathname}${search}#t=${encodeURIComponent(token)}`);
  window.location.reload();
}
