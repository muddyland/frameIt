/**
 * The page to open after signing in. `redirect` comes from the URL, so anyone
 * can craft it: only a path inside this app is accepted, never `//host` or a
 * full URL.
 */
export function afterLogin(redirect: unknown): string {
  if (typeof redirect !== 'string' || !/^\/(?![/\\])/.test(redirect)) return '/';
  return redirect;
}
