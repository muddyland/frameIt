/**
 * The settings form: mapping between the API's `Settings` and the editable
 * fields, the client-side validation, and the PATCH body.
 *
 * The limits mirror `FIELDS` in `crates/frameit-server/src/settings.rs`, so
 * the form never sends a value the server would reject. The server clamps the
 * seconds fields and rejects everything else; the form validates instead of
 * letting a value be silently changed.
 *
 * Numbers live as strings while edited (that is what the inputs hold) and are
 * parsed here. Only fields that differ from the last loaded `Settings` go
 * into the PATCH, as the issue asks.
 */
import type { Settings } from './api/types';

/**
 * The editable fields. The number fields are typed `Num` because Vue's v-model
 * casts `type=number` inputs to a number on input; they start as strings from
 * `formFrom`. `rotation` is a string because the `<select>` holds one.
 */
export interface SettingsForm {
  interval: Num;
  rotation: string;
  /** Single fallback title, used when the options list below is blank. */
  titleAbove: string;
  titleBelow: string;
  titleAboveOptions: string;
  titleBelowOptions: string;
  /** What new frames do by default: cycle the pool, or show one pinned item. */
  contentMode: 'pool' | 'pinned';
  /** The kind of item to pin; `''` means none (the server stores null and answers "" for both). */
  pinnedType: string;
  /** The item to pin; empty means none. */
  pinnedId: Num;
  poolOrder: 'random' | 'sequential';
  /** Whether a custom trailer weight is set; off means "proportional to the library". */
  customWeight: boolean;
  weight: Num;
  refresh: Num;
  /** Empty means "keep forever" (null on the server). */
  retention: Num;
  stale: Num;
}

/** Per-field errors, keyed by form field. Empty when the form is valid. */
export type SettingsErrors = Partial<Record<keyof SettingsForm, string>>;

/** The server's bounds, from `FIELDS` in settings.rs. */
const LIMITS = {
  interval: { min: 10, max: 86_400 },
  titleMax: 255,
  optionsMax: 4000,
  weight: { min: 0, max: 100 },
  refresh: { min: 5, max: 3600 },
  retention: { min: 1, max: 3650 },
  stale: { min: 10, max: 3600 },
} as const;

/** The rotations the server accepts. Typed `number[]` so `.includes` takes a
 *  parsed value, not just the literals. */
const ROTATIONS: readonly number[] = [0, 90, 180, 270];

export function formFrom(s: Settings): SettingsForm {
  return {
    interval: String(s.default_interval_seconds),
    rotation: String(s.default_rotation),
    titleAbove: s.default_title_above,
    titleBelow: s.default_title_below,
    titleAboveOptions: s.default_title_above_options,
    titleBelowOptions: s.default_title_below_options,
    contentMode: s.default_content_mode,
    pinnedType: s.default_pinned_type,
    pinnedId: s.default_pinned_id === null ? '' : String(s.default_pinned_id),
    poolOrder: s.pool_order,
    customWeight: s.trailer_weight_percent !== null,
    weight: s.trailer_weight_percent === null ? '30' : String(s.trailer_weight_percent),
    refresh: String(s.dashboard_refresh_seconds),
    retention: s.log_retention_days === null ? '' : String(s.log_retention_days),
    stale: String(s.now_playing_stale_seconds),
  };
}

/**
 * The inputs are `type=number`, and Vue's v-model casts those to a number on
 * input, so a field can hold a number at runtime even though it starts as a
 * string. Everything here accepts both. `wholeNumber` also refuses the forms
 * `type=number` still lets through ("1e3", "-5", "30.5", "").
 */
type Num = string | number;

function trimmed(v: Num): string {
  return String(v).trim();
}

function wholeNumber(v: Num): number {
  const s = trimmed(v);
  return /^\d+$/.test(s) ? Number(s) : NaN;
}

function rangeError(value: number, { min, max }: { min: number; max: number }, what: string, unit: string): string {
  return `${what} must be between ${min} and ${max} ${unit}.`;
}

export function validateForm(f: SettingsForm): SettingsErrors {
  const errors: SettingsErrors = {};

  const interval = wholeNumber(f.interval);
  if (Number.isNaN(interval)) errors.interval = 'Interval must be a whole number of seconds.';
  else if (interval < LIMITS.interval.min || interval > LIMITS.interval.max)
    errors.interval = rangeError(interval, LIMITS.interval, 'Interval', 'seconds');

  if (!ROTATIONS.includes(Number(f.rotation)))
    errors.rotation = 'Pick a rotation.';

  // The pinned defaults only have to make sense in pinned mode; the server
  // validates each field on its own either way.
  if (f.contentMode === 'pinned') {
    if (f.pinnedType !== 'poster' && f.pinnedType !== 'trailer')
      errors.pinnedType = 'Pick what to pin: a poster or a trailer.';
    const pinnedId = wholeNumber(f.pinnedId);
    if (Number.isNaN(pinnedId) || pinnedId < 1) errors.pinnedId = 'Pick the item to pin.';
  }

  for (const [key, value] of [
    ['titleAbove', f.titleAbove],
    ['titleBelow', f.titleBelow],
  ] as const) {
    if (value.trim().length > LIMITS.titleMax)
      errors[key] = `Title must be at most ${LIMITS.titleMax} characters.`;
  }

  for (const [key, value] of [
    ['titleAboveOptions', f.titleAboveOptions],
    ['titleBelowOptions', f.titleBelowOptions],
  ] as const) {
    if (value.trim().length > LIMITS.optionsMax)
      errors[key] = `Text options must be at most ${LIMITS.optionsMax} characters.`;
  }

  if (f.customWeight) {
    const weight = wholeNumber(f.weight);
    if (Number.isNaN(weight)) errors.weight = 'Trailer mix must be a whole number.';
    else if (weight < LIMITS.weight.min || weight > LIMITS.weight.max)
      errors.weight = rangeError(weight, LIMITS.weight, 'Trailer mix', 'percent');
  }

  const refresh = wholeNumber(f.refresh);
  if (Number.isNaN(refresh)) errors.refresh = 'Refresh must be a whole number of seconds.';
  else if (refresh < LIMITS.refresh.min || refresh > LIMITS.refresh.max)
    errors.refresh = rangeError(refresh, LIMITS.refresh, 'Refresh', 'seconds');

  if (trimmed(f.retention) !== '') {
    const retention = wholeNumber(f.retention);
    if (Number.isNaN(retention)) errors.retention = 'Retention must be a whole number of days.';
    else if (retention < LIMITS.retention.min || retention > LIMITS.retention.max)
      errors.retention = rangeError(retention, LIMITS.retention, 'Retention', 'days');
  }

  const stale = wholeNumber(f.stale);
  if (Number.isNaN(stale)) errors.stale = 'Stale timeout must be a whole number of seconds.';
  else if (stale < LIMITS.stale.min || stale > LIMITS.stale.max)
    errors.stale = rangeError(stale, LIMITS.stale, 'Stale timeout', 'seconds');

  return errors;
}

/**
 * The PATCH body: only the fields that differ from `before`, with the server's
 * key names. Text is compared and sent trimmed, the way the server stores it;
 * empty text fields and an empty retention become null.
 */
export function changesFrom(f: SettingsForm, before: Settings): Record<string, unknown> {
  const changes: Record<string, unknown> = {};
  const put = (key: string, value: unknown, old: unknown) => {
    if (value !== old) changes[key] = value;
  };

  const interval = wholeNumber(f.interval);
  if (!Number.isNaN(interval)) put('default_interval_seconds', interval, before.default_interval_seconds);

  const rotation = Number(f.rotation);
  if (ROTATIONS.includes(rotation)) put('default_rotation', rotation, before.default_rotation);

  put('default_content_mode', f.contentMode, before.default_content_mode);
  // The pinned pair is hidden in pool mode, so half-made edits to it there
  // must not replace the saved item.
  if (f.contentMode === 'pinned') {
    // `''` is the server's own answer for "none", so it compares and sends as is.
    put('default_pinned_type', f.pinnedType, before.default_pinned_type);

    const pinnedIdText = trimmed(f.pinnedId);
    const pinnedId = pinnedIdText === '' ? null : wholeNumber(pinnedIdText);
    if (pinnedId === null || !Number.isNaN(pinnedId))
      put('default_pinned_id', pinnedId, before.default_pinned_id);
  }

  // The server stores empty text as NULL and answers "" for both, so treat
  // the two as the same value: a whitespace-only edit of an empty field is no
  // change, not a null PATCH.
  const sameText = (a: string, b: string) => (a === '' ? null : a) === (b === '' ? null : b);

  // The single titles are the fallback for the options lists: `_pick_banner`
  // serves the list when it has options and the single title when it does not,
  // so clearing a list without being able to clear the title leaves a banner
  // nobody can remove. Same trim-and-null rules as `text_or_null` server-side.
  const aboveTitle = f.titleAbove.trim();
  if (!sameText(before.default_title_above, aboveTitle))
    changes['default_title_above'] = aboveTitle === '' ? null : aboveTitle;
  const belowTitle = f.titleBelow.trim();
  if (!sameText(before.default_title_below, belowTitle))
    changes['default_title_below'] = belowTitle === '' ? null : belowTitle;

  const above = f.titleAboveOptions.trim();
  if (!sameText(before.default_title_above_options, above))
    changes['default_title_above_options'] = above === '' ? null : above;
  const below = f.titleBelowOptions.trim();
  if (!sameText(before.default_title_below_options, below))
    changes['default_title_below_options'] = below === '' ? null : below;

  put('pool_order', f.poolOrder, before.pool_order);

  const weight = f.customWeight ? wholeNumber(f.weight) : null;
  if (!f.customWeight || !Number.isNaN(weight))
    put('trailer_weight_percent', weight, before.trailer_weight_percent);

  const refresh = wholeNumber(f.refresh);
  if (!Number.isNaN(refresh)) put('dashboard_refresh_seconds', refresh, before.dashboard_refresh_seconds);

  const retentionText = trimmed(f.retention);
  const retention = retentionText === '' ? null : wholeNumber(retentionText);
  if (retention === null || !Number.isNaN(retention))
    put('log_retention_days', retention, before.log_retention_days);

  const stale = wholeNumber(f.stale);
  if (!Number.isNaN(stale)) put('now_playing_stale_seconds', stale, before.now_playing_stale_seconds);

  return changes;
}