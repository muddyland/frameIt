/** "5m ago". `now` is passed in so a list rendered together agrees with itself. */
export function timeSince(iso: string | null, now: number): string {
  const then = iso === null ? NaN : Date.parse(iso);
  if (Number.isNaN(then)) return 'never';
  // The two clocks differ a little; a moment in the future is "now".
  const s = Math.max(0, Math.floor((now - then) / 1000));
  if (s < 5) return 'just now';
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86_400)}d ago`;
}

/** "4:05", for a countdown. */
export function minutesSeconds(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}
