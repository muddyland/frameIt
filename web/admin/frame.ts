import type { Frame } from './api/types';

/**
 * `last_seen` moves only when the kiosk sends a request, and it reads its
 * config every 30 s. So this is two missed reads (the legacy threshold, too).
 */
export const FRAME_OFFLINE_AFTER_MS = 60_000;

export type FrameStatus = 'online' | 'offline' | 'never';

export function frameStatus(frame: Frame, now: number): FrameStatus {
  if (!frame.last_seen) return 'never';
  return now - Date.parse(frame.last_seen) < FRAME_OFFLINE_AFTER_MS ? 'online' : 'offline';
}

/** `none`: no agent was ever enrolled for this frame. */
export type AgentStatus = 'connected' | 'disconnected' | 'none';

export function agentStatus(frame: Frame): AgentStatus {
  const a = frame.agent;
  if (a?.connected) return 'connected';
  return a && (a.version || a.last_seen) ? 'disconnected' : 'none';
}

export function frameName(frame: Frame): string {
  return frame.name || frame.agent?.hostname || `Frame ${frame.id}`;
}

export function contentLabel(type: string): string {
  switch (type) {
    case 'poster':
      return 'Poster';
    case 'trailer':
      return 'Trailer';
    case 'now_playing':
      return 'Now playing';
    default:
      return type;
  }
}
