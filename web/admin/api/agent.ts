/**
 * The agent relay: one frame's agent, called through the server (#11).
 *
 * The relay answers a plain call with `{ "result": … }` and the two apt
 * methods with a `text/plain` stream. 503 is the agent being offline, or lost
 * during the call; 502 carries the agent's own message and a `code`; 504 means
 * no answer in time, and the agent may still be working on it.
 */
import { api, ApiError, type RequestOptions } from './client';

/** The relay path of one agent method on one frame. */
export function agentPath(frameId: number, method: string): string {
  return `/frames/${frameId}/agent/${method}`;
}

/**
 * Calls one agent method and unwraps the `{ result }`. The apt methods stream:
 * use `api.streamLines` on [`agentPath`] for those.
 */
export async function agentCall<T>(
  frameId: number,
  method: string,
  params: unknown = {},
  opts?: RequestOptions,
): Promise<T> {
  const res = await api.post<{ result: T }>(agentPath(frameId, method), params, opts);
  return res.result;
}

/** An agent call's failure, in the words the panel shows. */
export function agentErrorMessage(e: unknown): string {
  if (agentOffline(e)) return 'agent offline';
  return e instanceof Error ? e.message : String(e);
}

/** True when the call failed because the agent is not connected. */
export function agentOffline(e: unknown): boolean {
  return e instanceof ApiError && e.status === 503;
}

/** True when the failure is the agent's own answer, which proves it is connected. */
export function agentAnswered(e: unknown): boolean {
  return e instanceof ApiError && e.status === 502;
}

/** True when the server stopped waiting. The agent may still finish the job. */
export function agentTimedOut(e: unknown): boolean {
  return e instanceof ApiError && e.status === 504;
}
