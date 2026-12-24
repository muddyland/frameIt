<script setup lang="ts">
import { useAgentSession } from '../../agentSession';
import type { Frame } from '../../api/types';
import { frameName } from '../../frame';
import AgentApt from './AgentApt.vue';
import AgentSystem from './AgentSystem.vue';
import AgentUpdate from './AgentUpdate.vue';
import AgentWifi from './AgentWifi.vue';

/** One frame's agent (#11). The sections share a session, which ends when the panel closes. */
const { frame } = defineProps<{ frame: Frame }>();

const session = useAgentSession(frame.id, () => frameName(frame));
const { offline } = session;
</script>

<template>
  <div class="sections">
    <p
      v-if="offline"
      class="alert warn"
      role="status"
      data-test="offline"
    >
      Agent offline. This panel picks up again when it reconnects.
    </p>
    <AgentUpdate
      :session="session"
      :frame="frame"
    />
    <AgentSystem :session="session" />
    <AgentApt :session="session" />
    <AgentWifi :session="session" />
  </div>
</template>

<style scoped>
.sections {
  display: grid;
  /* Not `auto`, which would grow with the longest line of apt output. */
  grid-template-columns: minmax(0, 1fr);
  gap: 1.5rem;
}

.alert {
  margin: 0;
}

.sections :deep(h3) {
  margin: 0 0 0.6rem;
  font-size: 1rem;
}
</style>
