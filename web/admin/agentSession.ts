import { ref, shallowRef } from 'vue';

import { agentAnswered, agentCall, agentErrorMessage, agentOffline } from './api/agent';
import { useToastStore } from './stores/toasts';
import { unmountSignal } from './unmountSignal';

/** The server gives up on an agent after 60 s at most, so this only ends a dead connection. */
const CALL_TIMEOUT_MS = 65_000;

/**
 * One open agent panel (#11): its calls to one frame's agent, and whether that
 * agent is there. Call it in `setup`; the session ends with the component.
 */
export function useAgentSession(frameId: number, name: () => string) {
  const toasts = useToastStore();
  const signal = unmountSignal();
  /** The newest answer was "agent offline". The panel polls, so this follows the agent. */
  const offline = ref(false);
  /** Goes up when the agent is known to be back, so the sections don't wait for the next poll. */
  const returns = ref(0);

  async function call<T>(method: string, params: unknown, until?: AbortSignal): Promise<T> {
    try {
      const result = await agentCall<T>(frameId, method, params, {
        signal: until,
        timeoutMs: CALL_TIMEOUT_MS,
      });
      offline.value = false;
      return result;
    } catch (e) {
      if (agentOffline(e)) offline.value = true;
      else if (agentAnswered(e)) offline.value = false;
      throw e;
    }
  }

  /**
   * Something the user asked for. Closing the panel doesn't take it back (the
   * agent already has it), so it isn't aborted, and its outcome is a toast.
   */
  const act = <T>(method: string, params: unknown = {}) => call<T>(method, params);

  /** Something other than a call has shown that the agent is connected again. */
  function returned() {
    offline.value = false;
    returns.value += 1;
  }

  /** The answer to a method that only reads: the last good one, and why a newer try failed. */
  function reading<T>(method: string) {
    const value = shallowRef<T | null>(null);
    /** Empty when the agent is offline: the panel says that once, for all of them. */
    const error = ref('');
    let newest = 0;

    async function load(): Promise<void> {
      const n = ++newest;
      try {
        const answer = await call<T>(method, {}, signal);
        if (n !== newest) return;
        value.value = answer;
        error.value = '';
      } catch (e) {
        if (n !== newest || signal.aborted) return;
        error.value = agentOffline(e) ? '' : agentErrorMessage(e);
      }
    }

    /** Takes a value from elsewhere. Loads already under way are older, and dropped. */
    function set(v: T | null) {
      newest += 1;
      value.value = v;
      error.value = '';
    }

    return { value, error, load, set };
  }

  const succeeded = (text: string) => toasts.show('success', `${name()}: ${text}`);
  const failed = (e: unknown, text = agentErrorMessage(e)) =>
    toasts.failure(e, `${name()}: ${text}`);

  return { frameId, signal, offline, returns, returned, act, reading, succeeded, failed };
}

export type AgentSession = ReturnType<typeof useAgentSession>;
