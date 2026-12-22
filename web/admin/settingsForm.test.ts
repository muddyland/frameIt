import { describe, expect, it } from 'vitest';

import type { Settings } from './api/types';
import { changesFrom, formFrom, validateForm, type SettingsForm } from './settingsForm';

function settings(over: Partial<Settings> = {}): Settings {
  return {
    default_title_above: '',
    default_title_below: '',
    default_interval_seconds: 300,
    default_rotation: 0,
    default_content_mode: 'pool',
    default_pinned_type: '',
    default_pinned_id: null,
    pool_order: 'random',
    trailer_weight_percent: null,
    dashboard_refresh_seconds: 30,
    signal_poll_seconds: 1,
    log_retention_days: null,
    default_title_above_options: 'Now Playing',
    default_title_below_options: '',
    now_playing_token_set: false,
    now_playing_stale_seconds: 120,
    ...over,
  };
}

function form(over: Partial<SettingsForm> = {}): SettingsForm {
  return {
    interval: '300',
    rotation: '0',
    titleAbove: '',
    titleBelow: '',
    titleAboveOptions: 'Now Playing',
    titleBelowOptions: '',
    poolOrder: 'random',
    customWeight: false,
    weight: '30',
    refresh: '30',
    retention: '',
    stale: '120',
    ...over,
  };
}

describe('formFrom', () => {
  it('maps the server row onto the inputs', () => {
    expect(formFrom(settings())).toEqual(form());
    expect(formFrom(settings({ trailer_weight_percent: 40, log_retention_days: 30 }))).toMatchObject({
      customWeight: true,
      weight: '40',
      retention: '30',
    });
    expect(
      formFrom(settings({ default_title_above: 'Now Playing', default_title_below: 'Cinema Classics' })),
    ).toMatchObject({
      titleAbove: 'Now Playing',
      titleBelow: 'Cinema Classics',
    });
  });
});

describe('validateForm', () => {
  it('accepts a form built from the server row', () => {
    expect(validateForm(form())).toEqual({});
    expect(validateForm(form({ customWeight: true, weight: '0' }))).toEqual({});
    expect(validateForm(form({ retention: '3650' }))).toEqual({});
  });

  it('holds the interval to whole seconds in 10..86400', () => {
    for (const bad of ['', '9', '86401', '1e3', '-5', '30.5']) {
      expect(validateForm(form({ interval: bad }))).toHaveProperty('interval');
    }
    for (const good of ['10', '86400']) {
      expect(validateForm(form({ interval: good })).interval).toBeUndefined();
    }
  });

  it('rejects a rotation outside the four choices', () => {
    expect(validateForm(form({ rotation: '45' }))).toHaveProperty('rotation');
    expect(validateForm(form({ rotation: '270' })).rotation).toBeUndefined();
  });

  it('holds the text options to 4000 characters', () => {
    expect(validateForm(form({ titleAboveOptions: 'x'.repeat(4001) }))).toHaveProperty('titleAboveOptions');
    expect(validateForm(form({ titleBelowOptions: 'x'.repeat(4000) })).titleBelowOptions).toBeUndefined();
  });

  it('holds the single titles to 255 characters, like FIELDS does', () => {
    const tooLong = 'x'.repeat(256);
    expect(validateForm(form({ titleAbove: tooLong }))).toHaveProperty('titleAbove');
    expect(validateForm(form({ titleBelow: tooLong }))).toHaveProperty('titleBelow');
    expect(validateForm(form({ titleAbove: 'x'.repeat(255) })).titleAbove).toBeUndefined();
    expect(validateForm(form({ titleBelow: 'x'.repeat(255) })).titleBelow).toBeUndefined();
    // The server trims before counting, so padding around a valid title is fine.
    expect(validateForm(form({ titleAbove: `  ${'x'.repeat(255)}  ` })).titleAbove).toBeUndefined();
  });

  it('holds the trailer mix to 0..100, and only while it is custom', () => {
    expect(validateForm(form({ customWeight: true, weight: '101' }))).toHaveProperty('weight');
    expect(validateForm(form({ customWeight: true, weight: 'abc' }))).toHaveProperty('weight');
    expect(validateForm(form({ customWeight: true, weight: '100' })).weight).toBeUndefined();
    // Off means "proportional to the library": whatever the field holds is ignored.
    expect(validateForm(form({ customWeight: false, weight: '999' }))).toEqual({});
  });

  it('holds the refresh and the stale timeout to whole seconds', () => {
    expect(validateForm(form({ refresh: '4' }))).toHaveProperty('refresh');
    expect(validateForm(form({ refresh: '3601' }))).toHaveProperty('refresh');
    expect(validateForm(form({ stale: '9' }))).toHaveProperty('stale');
    expect(validateForm(form({ stale: '3601' }))).toHaveProperty('stale');
  });

  it('holds the retention to 1..3650 days, blank meaning forever', () => {
    for (const bad of ['0', '3651', 'x']) {
      expect(validateForm(form({ retention: bad }))).toHaveProperty('retention');
    }
    expect(validateForm(form({ retention: '' })).retention).toBeUndefined();
  });
});

describe('changesFrom', () => {
  it('is empty when nothing moved', () => {
    expect(changesFrom(form(), settings())).toEqual({});
  });

  it('sends only the fields that changed', () => {
    const changes = changesFrom(form({ interval: '600', poolOrder: 'sequential' }), settings());
    expect(changes).toEqual({ default_interval_seconds: 600, pool_order: 'sequential' });
  });

  it('sends trimmed text, and null for empty', () => {
    expect(changesFrom(form({ titleAboveOptions: '  Now Playing  ' }), settings())).toEqual({});
    const cleared = changesFrom(form({ titleBelowOptions: '' }), settings({ default_title_below_options: 'Cinema Classics' }));
    expect(cleared).toEqual({ default_title_below_options: null });
    const added = changesFrom(form({ titleBelowOptions: 'Cinema Classics' }), settings());
    expect(added).toEqual({ default_title_below_options: 'Cinema Classics' });
  });

  it('sends the single titles trimmed, and null for empty', () => {
    // Unchanged, and a whitespace-only edit of an already-empty field: no PATCH.
    expect(changesFrom(form({ titleAbove: 'Now Playing' }), settings({ default_title_above: 'Now Playing' }))).toEqual({});
    expect(changesFrom(form({ titleBelow: '   ' }), settings({ default_title_below: '' }))).toEqual({});
    const cleared = changesFrom(form({ titleAbove: '' }), settings({ default_title_above: 'Now Playing' }));
    expect(cleared).toEqual({ default_title_above: null });
    const added = changesFrom(form({ titleBelow: '  Cinema Classics  ' }), settings());
    expect(added).toEqual({ default_title_below: 'Cinema Classics' });
  });

  it('treats whitespace in an empty field as no change', () => {
    expect(changesFrom(form({ titleAboveOptions: '   ' }), settings({ default_title_above_options: '' }))).toEqual({});
  });

  it('sends null when the custom weight is switched off', () => {
    expect(changesFrom(form({ customWeight: false }), settings({ trailer_weight_percent: 40 }))).toEqual({
      trailer_weight_percent: null,
    });
    expect(changesFrom(form({ customWeight: true, weight: '55' }), settings())).toEqual({
      trailer_weight_percent: 55,
    });
  });

  it('sends null when the retention is cleared', () => {
    expect(changesFrom(form({ retention: '' }), settings({ log_retention_days: 30 }))).toEqual({
      log_retention_days: null,
    });
  });

  it('never sends the fields this page does not own', () => {
    const changes = changesFrom(
      form({
        interval: '600',
        rotation: '90',
        titleAboveOptions: 'A',
        titleBelowOptions: 'B',
        poolOrder: 'sequential',
        customWeight: true,
        weight: '10',
        refresh: '60',
        retention: '7',
        stale: '600',
      }),
      settings(),
    );
    expect(Object.keys(changes).sort()).toEqual([
      'dashboard_refresh_seconds',
      'default_interval_seconds',
      'default_rotation',
      'default_title_above_options',
      'default_title_below_options',
      'log_retention_days',
      'now_playing_stale_seconds',
      'pool_order',
      'trailer_weight_percent',
    ]);
  });
});