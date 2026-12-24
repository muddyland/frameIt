<script setup lang="ts">
import { ref } from 'vue';

import type { AgentSession } from '../../agentSession';
import { agentErrorMessage, agentPath } from '../../api/agent';
import { api, ApiError } from '../../api/client';
import UiButton from '../ui/UiButton.vue';
import UiLogViewer from '../ui/UiLogViewer.vue';

/**
 * `apt update` and `apt upgrade`, with the output as it arrives. Closing the
 * panel aborts the request, and the server then sends the agent `cancel`. That
 * ends the output, not apt: the agent never kills a running apt.
 */
const { session } = defineProps<{ session: AgentSession }>();

/** The server's last line, once the status code is long gone (`stream_response` in agents.rs). */
const EXIT = /^\[frameit\] exit code (-?\d+)$/;
const ERROR = /^\[frameit\] error: (.*)$/;

type Method = 'apt.update' | 'apt.upgrade';
const running = ref<Method | null>(null);
const lines = ref<string[]>([]);
const result = ref<{ ok: boolean; text: string } | null>(null);

async function run(method: Method) {
  if (running.value) return;
  running.value = method;
  lines.value = [];
  result.value = null;
  try {
    const path = agentPath(session.frameId, method);
    for await (const line of api.streamLines('POST', path, { signal: session.signal })) {
      lines.value.push(line);
    }
    result.value = outcome(lines.value.at(-1) ?? '');
  } catch (e) {
    if (session.signal.aborted) return;
    result.value = { ok: false, text: failure(e) };
  } finally {
    running.value = null;
  }
}

/** Only the last line counts: apt's own output could contain the same words. */
function outcome(last: string): { ok: boolean; text: string } {
  const code = EXIT.exec(last)?.[1];
  if (code !== undefined) return { ok: code === '0', text: `Finished with exit code ${code}.` };
  const error = ERROR.exec(last)?.[1];
  return { ok: false, text: error ?? 'The output ended without an exit code.' };
}

/** `busy` has more causes than apt (an agent restart that failed), so the agent's reason stays. */
function failure(e: unknown): string {
  const text = agentErrorMessage(e);
  return e instanceof ApiError && e.code === 'busy'
    ? `Another apt run is in progress. The agent says: ${text}`
    : text;
}
</script>

<template>
  <section data-test="apt">
    <h3>Packages</h3>
    <div class="row">
      <UiButton
        :busy="running === 'apt.update'"
        :disabled="running !== null"
        data-test="apt-update"
        @click="run('apt.update')"
      >
        apt update
      </UiButton>
      <UiButton
        :busy="running === 'apt.upgrade'"
        :disabled="running !== null"
        data-test="apt-upgrade"
        @click="run('apt.upgrade')"
      >
        apt upgrade
      </UiButton>
      <span
        v-if="running"
        class="muted"
        data-test="apt-running"
      >Closing this panel ends the output. apt itself runs to the end.</span>
    </div>
    <UiLogViewer
      v-if="running || lines.length"
      class="output"
      label="apt output"
      :lines="lines"
    />
    <p
      v-if="result"
      class="result"
      :class="{ failed: !result.ok }"
      role="status"
      data-test="apt-result"
    >
      {{ result.text }}
    </p>
  </section>
</template>

<style scoped>
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.6rem;
  font-size: 0.85rem;
}

.output {
  margin-top: 0.75rem;
}

.result {
  margin: 0.6rem 0 0;
  color: var(--ok);
  overflow-wrap: anywhere;
}

.result.failed {
  color: var(--danger);
}
</style>
