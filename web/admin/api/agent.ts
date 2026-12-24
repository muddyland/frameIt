/**
 * The agent relay: one frame's agent, called through the server (#11).
 *
 * The relay answers a plain call with `{ "result": … }` and the two apt
 * methods with a `text/plain` stream. Failures say what happened: 503 is the
 * agent being offline, 502 carries the agent's own message, and a `busy` code
 * means another apt run is in progress. [`agentErrorMessage`] turns those into
 * the words the page shows.
 */
import { api, ApiError } from './client';

/** The relay path of one agent method on one frame. */
export function agentPath(frameId: number, method: string): string {
  return `/frames/${frameId}/agent/${method}`;
}

/**
 * Calls one agent method and unwraps the `{ result }`. The apt methods stream
 * and are not called this way; they go through [`api.streamLines`] on
 * [`agentPath`], which ends with a `[frameit] exit code N` line.
 */
export async function agentCall<T>(frameId: number, method: string, params?: unknown): Promise<T> {
  const res = await api.post<{ result: T }>(agentPath(frameId, method), params ?? {});
  return res.result;
}

/** An agent call's failure, in the words the panel shows. */
export function agentErrorMessage(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === 'busy') return 'another apt run is in progress';
    if (e.status === 503) return 'agent offline';
    if (e.status === 504) return 'the agent did not answer in time';
    return e.message;
  }
  return e instanceof Error ? e.message : String(e);
}

/** True when the call failed because the agent is not connected (503). */
export function agentOffline(e: unknown): boolean {
  return e instanceof ApiError && e.status === 503;
}