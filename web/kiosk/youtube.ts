/** The parts of the YouTube IFrame API that the kiosk uses. */

export interface YouTubePlayer {
  playVideo(): void;
  pauseVideo(): void;
  getDuration(): number;
  getCurrentTime(): number;
  destroy(): void;
}

interface YouTubeApi {
  Player: new (
    iframe: HTMLIFrameElement,
    options: {
      events: {
        onReady(): void;
        onStateChange(event: { data: number }): void;
        onError(): void;
      };
    },
  ) => YouTubePlayer;
}

declare global {
  interface Window {
    YT?: Partial<YouTubeApi>;
    onYouTubeIframeAPIReady?: () => void;
  }
}

/** `YT.PlayerState` */
export const ENDED = 0;
export const PLAYING = 1;

let loading: Promise<YouTubeApi> | null = null;

/**
 * Loads YouTube's script when a trailer first needs it. A frame whose trailers
 * are all cached never contacts YouTube. A failed load is tried again the next
 * time.
 */
export function loadYouTube(): Promise<YouTubeApi> {
  loading ??= new Promise<YouTubeApi>((resolve, reject) => {
    const script = document.createElement('script');
    window.onYouTubeIframeAPIReady = () => resolve(window.YT as YouTubeApi);
    script.onerror = () => {
      loading = null;
      script.remove();
      reject(new Error("YouTube's player didn't load"));
    };
    script.src = 'https://www.youtube.com/iframe_api';
    document.head.append(script);
  });
  return loading;
}

/**
 * The player's iframe, made here and not by the API because of two attributes.
 * YouTube refuses to play (error 153) without a referrer, and the server's
 * `Referrer-Policy: same-origin` withholds it. So this frame alone sends one,
 * and only the origin. And muted from the start, or it may not autoplay.
 */
export function youTubeFrame(videoId: string): HTMLIFrameElement {
  const query = new URLSearchParams({
    enablejsapi: '1',
    origin: window.location.origin,
    autoplay: '1',
    mute: '1',
    controls: '0',
    playsinline: '1',
    rel: '0',
  });
  const iframe = document.createElement('iframe');
  iframe.referrerPolicy = 'strict-origin-when-cross-origin';
  iframe.allow = 'autoplay; encrypted-media';
  iframe.src = `https://www.youtube.com/embed/${encodeURIComponent(videoId)}?${query}`;
  return iframe;
}
