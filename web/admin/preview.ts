/** What `PreviewDialog` shows, from a row of either library. */
import type { Poster, Trailer } from './api/types';

export type PreviewItem =
  | { kind: 'poster'; title: string; url: string; above: string; below: string }
  | { kind: 'trailer'; title: string; videoUrl: string | null; thumbUrl: string; youtubeId: string };

export function posterPreview(p: Poster): PreviewItem {
  return {
    kind: 'poster',
    title: p.title_above || p.title_below || p.filename,
    url: p.url,
    // `null` is the default text from the settings, which the server picks anew
    // each time, so there is none to show here.
    above: p.title_above ?? '',
    below: p.title_below ?? '',
  };
}

export function trailerPreview(t: Trailer): PreviewItem {
  return {
    kind: 'trailer',
    title: t.title,
    videoUrl: t.cached_url,
    thumbUrl: t.thumb_url,
    youtubeId: t.youtube_id,
  };
}
